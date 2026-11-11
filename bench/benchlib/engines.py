"""Moteurs comparés : description, lancement, client HTTP, mesures de mémoire.

Un moteur est décrit par des gabarits de commandes (chargement en masse, serveur) et
par les chemins de ses points d'accès. Tout le reste du banc ne lui parle que par HTTP :
SPARQL Protocol pour les requêtes et les mises à jour, Graph Store Protocol pour les
données.
"""
import atexit
import http.client
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse

JSON_RESULTS = "application/sparql-results+json"
NTRIPLES = "application/n-triples"
NQUADS = "application/n-quads"


class EngineSpec:
    """Description d'un moteur. Les gabarits acceptent {dir}, {port}, {timeout} et {file}."""

    def __init__(self, name, serve=None, serve_memory=None, load=None, version=None,
                 query="/query", update="/update", store="/store", notes="", variant_of=None):
        self.name = name
        self.serve = serve
        self.serve_memory = serve_memory
        self.load = load
        self.version_command = version
        self.query_path, self.update_path, self.store_path = query, update, store
        self.notes = notes
        # Variante d'un autre moteur (même logiciel, autre mode de stockage) : mesurée, mais
        # ni sondée ni comparée, puisque ses réponses sont celles du moteur dont elle dérive.
        self.variant_of = variant_of

    @property
    def durable(self):
        return self.serve is not None and self.load is not None

    def version(self):
        if not self.version_command:
            return "?"
        try:
            output = subprocess.run(self.version_command, capture_output=True, text=True, timeout=20)
            return (output.stdout or output.stderr).strip().splitlines()[0]
        except (OSError, subprocess.SubprocessError, IndexError):
            return "?"

    def available(self):
        program = (self.serve or self.serve_memory)[0]
        return os.path.exists(program) or bool(_which(program))


def _which(program):
    for directory in os.environ.get("PATH", "").split(os.pathsep):
        candidate = os.path.join(directory, program)
        if os.path.isfile(candidate) and os.access(candidate, os.X_OK):
            return candidate
    return None


# Budget mémoire du stockage de rusted-store en mode disque : la valeur par défaut de
# l'exécutable, répétée ici pour figurer dans le rapport. La variable d'environnement
# RUSTED_BENCH_DISK_MEMORY la remplace (« 64M » pour mesurer sous un budget plus serré).
DISK_MEMORY = os.environ.get("RUSTED_BENCH_DISK_MEMORY", "256M")


def builtin_specs(root, tools):
    """Les moteurs connus du banc : rusted-store (ce dépôt) dans ses deux modes de stockage,
    et Oxigraph (référence)."""
    rusted = os.path.join(root, "target", "release", "rusted")
    oxigraph = os.path.join(tools, "bin", "oxigraph")
    bind = "127.0.0.1:{port}"
    return {
        "rusted-store": EngineSpec(
            "rusted-store",
            serve=[rusted, "serve", "--location", "{dir}", "--bind", bind, "--timeout", "{timeout}",
                   "--allow-network"],
            serve_memory=[rusted, "serve", "--bind", bind, "--timeout", "{timeout}", "--allow-network"],
            load=[rusted, "load", "--location", "{dir}", "{file}"],
            version=[rusted, "--version"],
            notes="données en mémoire vive, journal et points de contrôle sur disque ; "
                  "plafond de mémoire par requête de 512 Mio (valeur par défaut du serveur)"),
        # Le même exécutable en mode disque : un moteur à part entière, sondé et comparé comme
        # les autres, puisque ses réponses viennent d'un autre stockage. Il n'a pas de mode
        # sans dossier : là où le banc demande un magasin en mémoire, un dossier neuf en tient
        # lieu (voir start).
        "rusted-store-disque": EngineSpec(
            "rusted-store-disque",
            serve=[rusted, "serve", "--location", "{dir}", "--storage", "disk", "--storage-memory",
                   DISK_MEMORY, "--bind", bind, "--timeout", "{timeout}", "--allow-network"],
            load=[rusted, "load", "--location", "{dir}", "--storage", "disk", "--storage-memory",
                  DISK_MEMORY, "{file}"],
            version=[rusted, "--version"],
            notes="rusted-store en mode disque (--storage disk) : données dans des fichiers lus à la "
                  "demande, mémoire du stockage bornée à %s (--storage-memory) ; même plafond de "
                  "mémoire par requête" % DISK_MEMORY),
        "oxigraph": EngineSpec(
            "oxigraph",
            # Sans --timeout-s : cette option crée, pour chaque requête, un fil qui vit toute la
            # durée du délai ; à haut débit le serveur atteint la limite de fils du système.
            # Le délai est tenu par le client, qui relance le serveur s'il est dépassé.
            serve=[oxigraph, "serve", "--location", "{dir}", "--bind", bind],
            serve_memory=[oxigraph, "serve", "--bind", bind],
            load=[oxigraph, "load", "--location", "{dir}", "--file", "{file}"],
            version=[oxigraph, "--version"],
            notes="stockage sur disque (RocksDB) ; ni plafond de mémoire ni délai par requête "
                  "(le délai est tenu par le client du banc)"),
        "oxigraph-memoire": EngineSpec(
            "oxigraph-memoire",
            serve_memory=[oxigraph, "serve", "--bind", bind],
            version=[oxigraph, "--version"], variant_of="oxigraph",
            notes="Oxigraph sans stockage : données en mémoire vive, chargées par HTTP, rien n'est conservé"),
    }


def load_specs(path):
    """Lit des moteurs supplémentaires dans un fichier JSON : {nom: {serve, load, …}}."""
    with open(path, encoding="utf-8") as stream:
        document = json.load(stream)
    return {name: EngineSpec(name, **fields) for name, fields in document.items()}


class Response:
    __slots__ = ("status", "headers", "body", "seconds", "error")

    def __init__(self, status, headers, body, seconds, error=None):
        self.status, self.headers, self.body, self.seconds, self.error = status, headers, body, seconds, error

    @property
    def ok(self):
        return self.error is None and 200 <= self.status < 300

    def content_type(self):
        return self.headers.get("content-type", "").split(";")[0].strip().lower()

    def text(self, limit=300):
        try:
            return self.body[:limit].decode("utf-8", "replace")
        except AttributeError:
            return ""

    def failure(self):
        """Motif court d'un échec, pour les rapports."""
        if self.error:
            return self.error
        return "HTTP %d : %s" % (self.status, " ".join(self.text(200).split()))


class Client:
    """Connexion HTTP persistante vers un serveur local."""

    def __init__(self, port, timeout):
        self.port, self.timeout = port, timeout
        self.connection = None

    def close(self):
        if self.connection is not None:
            try:
                self.connection.close()
            except OSError:
                pass
            self.connection = None

    def request(self, method, path, body=None, headers=None):
        headers = dict(headers or {})
        if isinstance(body, str):
            body = body.encode("utf-8")
        start = time.perf_counter()
        for attempt in (0, 1):
            fresh = self.connection is None
            if fresh:
                self.connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=self.timeout)
            try:
                self.connection.request(method, path, body=body, headers=headers)
                answer = self.connection.getresponse()
                data = answer.read()
                seconds = time.perf_counter() - start
                names = {name.lower(): value for name, value in answer.getheaders()}
                if names.get("connection", "").lower() == "close":
                    self.close()
                return Response(answer.status, names, data, seconds)
            except socket.timeout:
                self.close()
                return Response(0, {}, b"", time.perf_counter() - start, "délai dépassé (%d s)" % self.timeout)
            except (http.client.HTTPException, OSError) as error:
                self.close()
                # Une connexion gardée ouverte a pu être fermée par le serveur : un seul nouvel essai.
                if fresh or attempt == 1:
                    return Response(0, {}, b"", time.perf_counter() - start,
                                    "connexion : %s" % (error.__class__.__name__ + " " + str(error)).strip())
        raise AssertionError("inatteignable")


_RUNNING = []


def _stop_all():
    for server in list(_RUNNING):
        server.stop()


atexit.register(_stop_all)


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


class Server:
    """Un moteur en cours d'exécution."""

    def __init__(self, spec, port, process, log_path, timeout):
        self.spec, self.port, self.process, self.log_path, self.timeout = spec, port, process, log_path, timeout
        self.name = spec.name
        self.client = Client(port, timeout + 10)
        self.startup_seconds = None
        self.workdir = self.location = None
        self.restarts = 0

    def restart(self):
        """Arrête puis relance le serveur (après une requête restée sans réponse). Un
        magasin en mémoire repart vide : à l'appelant de le recharger."""
        self.stop()
        fresh = start(self.spec, self.workdir, self.location, self.timeout)
        self.port, self.process, self.log_path, self.client = fresh.port, fresh.process, fresh.log_path, fresh.client
        _RUNNING.remove(fresh)
        _RUNNING.append(self)
        self.restarts += 1

    def url(self, path):
        return "http://127.0.0.1:%d%s" % (self.port, path)

    # -- SPARQL Protocol
    def query(self, text, accept=JSON_RESULTS):
        return self.client.request("POST", self.spec.query_path, text,
                                   {"Content-Type": "application/sparql-query", "Accept": accept})

    def update(self, text):
        return self.client.request("POST", self.spec.update_path, text,
                                   {"Content-Type": "application/sparql-update"})

    # -- Graph Store Protocol
    def store_path(self, graph=None):
        if graph is None:
            return self.spec.store_path
        if graph == "default":
            return self.spec.store_path + "?default"
        return self.spec.store_path + "?graph=" + urllib.parse.quote(graph, safe="")

    def send_data(self, body, content_type, graph=None, method="POST"):
        return self.client.request(method, self.store_path(graph), body, {"Content-Type": content_type})

    def dump(self):
        return self.client.request("GET", self.store_path(), None, {"Accept": NQUADS})

    def raw(self, method, path, body=None, headers=None):
        return self.client.request(method, path, body, headers)

    # -- processus
    def alive(self):
        return self.process.poll() is None

    def memory(self):
        """(mémoire résidente, plus haut de la mémoire résidente) en octets ; None si inconnu."""
        return process_memory(self.process.pid)

    def log_tail(self, lines=8):
        try:
            with open(self.log_path, encoding="utf-8", errors="replace") as stream:
                return "".join(stream.readlines()[-lines:]).strip()
        except OSError:
            return ""

    def stop(self):
        self.client.close()
        if self in _RUNNING:
            _RUNNING.remove(self)
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=20)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()


def start(spec, workdir, location=None, timeout=60, ready_timeout=300):
    """Lance le serveur d'un moteur et attend qu'il réponde. `location` : dossier des
    données, ou None pour un magasin en mémoire."""
    template = spec.serve if location else spec.serve_memory
    os.makedirs(workdir, exist_ok=True)
    if template is None and location is None and spec.serve is not None:
        # Pas de mode sans stockage : un dossier neuf en tient lieu.
        template, location = spec.serve, tempfile.mkdtemp(prefix="%s-" % spec.name, dir=workdir)
    if template is None:
        raise RuntimeError("%s : pas de mode %s" % (spec.name, "durable" if location else "en mémoire"))
    port = free_port()
    command = [part.format(dir=location, port=port, timeout=timeout) for part in template]
    log_path = os.path.join(workdir, "%s-%d.log" % (spec.name, port))
    begin = time.perf_counter()
    with open(log_path, "wb") as log:
        process = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
    server = Server(spec, port, process, log_path, timeout)
    server.workdir, server.location = workdir, location
    _RUNNING.append(server)
    deadline = begin + ready_timeout
    while time.perf_counter() < deadline:
        if process.poll() is not None:
            _RUNNING.remove(server)
            raise RuntimeError("%s s'est arrêté au démarrage (code %s) :\n%s"
                               % (spec.name, process.returncode, server.log_tail()))
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=1):
                pass
        except OSError:
            time.sleep(0.02)
            continue
        if server.query("ASK {}").ok:
            server.startup_seconds = time.perf_counter() - begin
            return server
        time.sleep(0.05)
    server.stop()
    raise RuntimeError("%s ne répond pas après %d s :\n%s" % (spec.name, ready_timeout, server.log_tail()))


def bulk_load(spec, location, files):
    """Charge des fichiers par la commande de chargement en masse du moteur.
    Rend (secondes, plus haut de la mémoire résidente en octets ou None)."""
    if spec.load is None:
        raise RuntimeError("%s : pas de commande de chargement" % spec.name)
    total, peak = 0.0, None
    for path in files:
        command = [part.format(dir=location, file=path) for part in spec.load]
        begin = time.perf_counter()
        process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                   stdin=subprocess.DEVNULL)
        watcher = _PeakWatcher(process.pid)
        output = process.stdout.read()
        _, status, usage = os.wait4(process.pid, 0)
        process.returncode = os.waitstatus_to_exitcode(status) if hasattr(os, "waitstatus_to_exitcode") \
            else (status >> 8)
        total += time.perf_counter() - begin
        observed = watcher.stop()
        if process.returncode != 0:
            raise RuntimeError("%s : échec du chargement de %s (code %d) :\n%s"
                               % (spec.name, path, process.returncode, output.decode("utf-8", "replace")[-600:]))
        if observed is None:
            # Processus trop bref pour être observé (ou système sans /proc) : valeur du système,
            # qui peut inclure la mémoire du pilote au moment de la création du processus.
            observed = usage.ru_maxrss if sys.platform == "darwin" else usage.ru_maxrss * 1024
        peak = observed if peak is None else max(peak, observed)
    return total, peak


class _PeakWatcher:
    """Relève le plus haut de la mémoire résidente d'un processus pendant qu'il s'exécute."""

    def __init__(self, pid):
        self.pid, self.peak, self.running = pid, None, True
        self.thread = threading.Thread(target=self._watch, daemon=True)
        self.thread.start()

    def _watch(self):
        while self.running:
            try:
                with open("/proc/%d/status" % self.pid, encoding="ascii") as stream:
                    for line in stream:
                        if line.startswith("VmHWM:"):
                            value = int(line.split()[1]) * 1024
                            self.peak = value if self.peak is None else max(self.peak, value)
                            break
            except (OSError, ValueError):
                pass
            time.sleep(0.01)

    def stop(self):
        self.running = False
        self.thread.join(timeout=1)
        return self.peak


def process_memory(pid):
    try:
        with open("/proc/%d/status" % pid, encoding="ascii") as stream:
            fields = dict(line.split(":", 1) for line in stream if ":" in line)
        return (int(fields["VmRSS"].split()[0]) * 1024, int(fields["VmHWM"].split()[0]) * 1024)
    except (OSError, KeyError, ValueError):
        pass
    try:
        output = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True, timeout=10)
        return (int(output.stdout.split()[0]) * 1024, None)
    except (OSError, subprocess.SubprocessError, ValueError, IndexError):
        return (None, None)


def directory_size(path):
    total = 0
    for folder, _, names in os.walk(path):
        for name in names:
            try:
                total += os.path.getsize(os.path.join(folder, name))
            except OSError:
                pass
    return total


def machine():
    """Description de la machine, pour l'en-tête du rapport."""
    info = {"système": "%s %s" % (os.uname().sysname, os.uname().machine), "cœurs": os.cpu_count()}
    try:
        with open("/proc/cpuinfo", encoding="utf-8") as stream:
            for line in stream:
                if line.startswith("model name"):
                    info["processeur"] = line.split(":", 1)[1].strip()
                    break
        with open("/proc/meminfo", encoding="utf-8") as stream:
            for line in stream:
                if line.startswith("MemTotal"):
                    info["mémoire"] = "%.1f Gio" % (int(line.split()[1]) / 1048576)
                    break
    except OSError:
        pass
    return info
