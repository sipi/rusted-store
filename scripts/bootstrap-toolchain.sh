#!/usr/bin/env bash
# -----------------------------------------------------------------------------
# bootstrap-toolchain.sh — installation VÉRIFIÉE de Rust 1.95.0 en environnement
# à sortie réseau restreinte (bac à sable sans accès à static.rust-lang.org).
#
# Sur un poste normal, n'utilisez PAS ce script : installez Rust avec rustup
# (https://rustup.rs). rusted-store n'a aucune dépendance externe, `cargo build`
# suffit ensuite.
#
# Principe de confiance
# ---------------------
# Les archives officielles de Rust sont récupérées via un miroir tiers (paquet
# npm `@rust-sandbox/rust-1-95-x86_64-linux`). L'éditeur de ce paquet n'est PAS
# considéré comme digne de confiance : on n'exécute aucun de ses scripts, et
# chaque archive est comparée aux empreintes SHA-256 officielles ci-dessous.
#
# Source des empreintes : dépôt officiel rust-lang/rust, fichier `src/stage0`
# au tag `1.96.0` (qui épingle son compilateur d'amorçage, 1.95.0) :
#   gh api "repos/rust-lang/rust/contents/src/stage0?ref=1.96.0" --jq .content | base64 -d
# Toute divergence interrompt l'installation avant la moindre exécution.
# -----------------------------------------------------------------------------
set -euo pipefail

RUST_VERSION="1.95.0"
TARGET="x86_64-unknown-linux-gnu"
PREFIX="${RUST_INSTALL_PREFIX:-$HOME/.local/rust}"
NPM_TGZ_URL="https://registry.npmjs.org/@rust-sandbox/rust-1-95-x86_64-linux/-/rust-1-95-x86_64-linux-1.95.0.tgz"

# Empreintes officielles (rust-lang/rust@1.96.0:src/stage0, dist/2026-04-16).
declare -A OFFICIAL_SHA256=(
  ["rustc-${RUST_VERSION}-${TARGET}.tar.xz"]="8426a3d170a5879f5682f5fbdd024a1779b3951e7baba685af2d6dc32a6dfc15"
  ["rust-std-${RUST_VERSION}-${TARGET}.tar.xz"]="047ea7098803d3500fa1072e9cee5392697e21525559e4458128a2bf874aa382"
  ["cargo-${RUST_VERSION}-${TARGET}.tar.xz"]="e74edd2cf7d0f1f1383b4f00eb90c843750bc489e2ccf7214e6476678a907425"
)

if [[ -x "$PREFIX/bin/cargo" && -x "$PREFIX/bin/rustc" ]] \
   && "$PREFIX/bin/rustc" --version 2>/dev/null | grep -q "rustc ${RUST_VERSION} "; then
  echo "Rust ${RUST_VERSION} déjà installé dans $PREFIX"
  echo "export PATH=\"$PREFIX/bin:\$PATH\""
  exit 0
fi

if [[ "$(uname -s)-$(uname -m)" != "Linux-x86_64" ]]; then
  echo "Ce script ne gère que Linux x86_64 ; utilisez rustup." >&2
  exit 1
fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

echo "[1/4] Téléchargement du miroir npm (données uniquement, aucun script exécuté)…"
curl --fail --silent --show-error --location --max-time 900 -o "$WORK/mirror.tgz" "$NPM_TGZ_URL"

echo "[2/4] Extraction des seules archives de composants…"
mkdir -p "$WORK/mirror"
for name in "${!OFFICIAL_SHA256[@]}"; do
  tar -xzf "$WORK/mirror.tgz" -C "$WORK/mirror" "package/components/$name"
done

echo "[3/4] Vérification SHA-256 contre les empreintes officielles…"
for name in "${!OFFICIAL_SHA256[@]}"; do
  expected="${OFFICIAL_SHA256[$name]}"
  actual="$(sha256sum "$WORK/mirror/package/components/$name" | cut -d' ' -f1)"
  if [[ "$actual" != "$expected" ]]; then
    echo "ÉCHEC : empreinte inattendue pour $name" >&2
    echo "  attendue : $expected" >&2
    echo "  obtenue  : $actual" >&2
    echo "Installation interrompue : rien n'a été exécuté." >&2
    exit 2
  fi
  echo "  OK  $name"
done

echo "[4/4] Installation dans $PREFIX (install.sh officiel des archives vérifiées)…"
mkdir -p "$PREFIX"
for component in rustc rust-std cargo; do
  name="${component}-${RUST_VERSION}-${TARGET}"
  mkdir -p "$WORK/x"
  tar -xJf "$WORK/mirror/package/components/$name.tar.xz" -C "$WORK/x"
  "$WORK/x/$name/install.sh" --prefix="$PREFIX" --disable-ldconfig >/dev/null
  rm -rf "$WORK/x"
done

"$PREFIX/bin/rustc" --version
"$PREFIX/bin/cargo" --version
echo
echo "Ajoutez la chaîne d'outils au PATH :"
echo "  export PATH=\"$PREFIX/bin:\$PATH\""
