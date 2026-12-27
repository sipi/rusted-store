//! Contrôles croisés de l'inférence (voir `docs/inference/`, I4.10) :
//!
//! * les triplets axiomatiques, recopiés ici de la norme une seconde fois ;
//! * les fermetures des graphes des tests du W3C, contrôlées par le modèle ;
//! * un **second calcul** des fermetures par le moteur SPARQL, sans inférence, à
//!   partir des mêmes tables de règles traduites en `INSERT … WHERE` ;
//! * les réponses du moteur de requêtes sous inférence, confrontées aux fermetures
//!   calculées hors du magasin par la procédure de la norme.

use rusted_inference::engine::Saturation;
use rusted_inference::entail::GraphClosure;
use rusted_inference::graph::{Entry, TermTable};
use rusted_inference::index::TripleSet;
use rusted_inference::rule::{Atom, Pattern, Premise, Rule};
use rusted_inference::semantics::violations;
use rusted_inference::testing::{Profile, Random, random_graph, random_probe, turtle};
use rusted_inference::vocab::container_membership_index;
use rusted_inference::{Datatype, Recognized, Regime, Source, Theory, Verdict, entails};
use rusted_model::{GraphName, Quad, Term, Triple};
use rusted_store::{Entailment, LoadOptions, QueryOptions, QueryResults, RdfFormat, Store};
use rusted_testsuite::default_test_root;
use rusted_testsuite::isomorphism::are_isomorphic;
use std::path::Path;

fn cases(default: u64) -> u64 {
    std::env::var("RUSTED_INFERENCE_CASES").ok().and_then(|text| text.parse().ok()).unwrap_or(default)
}

fn quads(triples: impl IntoIterator<Item = Triple>) -> Vec<Quad> {
    triples.into_iter().map(|triple| triple.in_graph(GraphName::DefaultGraph)).collect()
}

fn show(graph: &[Triple]) -> String {
    graph.iter().map(|triple| format!("{triple}\n")).collect()
}

// ----- Triplets axiomatiques ---------------------------------------------------------------

/// Les triplets axiomatiques RDF, tels que les donne *RDF 1.2 Semantics*, § 8.
const RDF_AXIOMS: &str = "
rdf:type rdf:type rdf:Property .
rdf:subject rdf:type rdf:Property .
rdf:predicate rdf:type rdf:Property .
rdf:object rdf:type rdf:Property .
rdf:reifies rdf:type rdf:Property .
rdf:first rdf:type rdf:Property .
rdf:rest rdf:type rdf:Property .
rdf:value rdf:type rdf:Property .
rdf:nil rdf:type rdf:List .
rdf:_1 rdf:type rdf:Property .
rdf:_2 rdf:type rdf:Property .
";

/// Les triplets axiomatiques RDFS, tels que les donne *RDF 1.2 Semantics*, § 9.
const RDFS_AXIOMS: &str = "
rdf:type rdfs:domain rdfs:Resource .
rdf:reifies rdfs:domain rdfs:Resource .
rdfs:domain rdfs:domain rdf:Property .
rdfs:range rdfs:domain rdf:Property .
rdfs:subPropertyOf rdfs:domain rdf:Property .
rdfs:subClassOf rdfs:domain rdfs:Class .
rdf:subject rdfs:domain rdf:Statement .
rdf:predicate rdfs:domain rdf:Statement .
rdf:object rdfs:domain rdf:Statement .
rdfs:member rdfs:domain rdfs:Resource .
rdf:first rdfs:domain rdf:List .
rdf:rest rdfs:domain rdf:List .
rdfs:seeAlso rdfs:domain rdfs:Resource .
rdfs:isDefinedBy rdfs:domain rdfs:Resource .
rdfs:comment rdfs:domain rdfs:Resource .
rdfs:label rdfs:domain rdfs:Resource .
rdf:value rdfs:domain rdfs:Resource .
rdf:type rdfs:range rdfs:Class .
rdf:reifies rdfs:range rdfs:Proposition .
rdfs:domain rdfs:range rdfs:Class .
rdfs:range rdfs:range rdfs:Class .
rdfs:subPropertyOf rdfs:range rdf:Property .
rdfs:subClassOf rdfs:range rdfs:Class .
rdf:subject rdfs:range rdfs:Resource .
rdf:predicate rdfs:range rdfs:Resource .
rdf:object rdfs:range rdfs:Resource .
rdfs:member rdfs:range rdfs:Resource .
rdf:first rdfs:range rdfs:Resource .
rdf:rest rdfs:range rdf:List .
rdfs:seeAlso rdfs:range rdfs:Resource .
rdfs:isDefinedBy rdfs:range rdfs:Resource .
rdfs:comment rdfs:range rdfs:Literal .
rdfs:label rdfs:range rdfs:Literal .
rdf:value rdfs:range rdfs:Resource .
rdf:Alt rdfs:subClassOf rdfs:Container .
rdf:Bag rdfs:subClassOf rdfs:Container .
rdf:Seq rdfs:subClassOf rdfs:Container .
rdfs:ContainerMembershipProperty rdfs:subClassOf rdf:Property .
rdfs:Proposition rdfs:subClassOf rdfs:Resource .
rdfs:isDefinedBy rdfs:subPropertyOf rdfs:seeAlso .
rdfs:Datatype rdfs:subClassOf rdfs:Class .
rdf:_1 rdf:type rdfs:ContainerMembershipProperty .
rdf:_1 rdfs:domain rdfs:Resource .
rdf:_1 rdfs:range rdfs:Resource .
rdf:_2 rdf:type rdfs:ContainerMembershipProperty .
rdf:_2 rdfs:domain rdfs:Resource .
rdf:_2 rdfs:range rdfs:Resource .
";

/// « Some rdfs-valid triples » : triplets que la norme dit vrais dans toute
/// interprétation RDFS (§ 9), sans en faire des axiomes.
const RDFS_VALID: &str = "
rdfs:Resource rdf:type rdfs:Class .
rdfs:Class rdf:type rdfs:Class .
rdfs:Literal rdf:type rdfs:Class .
rdfs:Datatype rdf:type rdfs:Class .
rdf:Seq rdf:type rdfs:Class .
rdf:Bag rdf:type rdfs:Class .
rdf:Alt rdf:type rdfs:Class .
rdfs:Container rdf:type rdfs:Class .
rdf:List rdf:type rdfs:Class .
rdfs:ContainerMembershipProperty rdf:type rdfs:Class .
rdf:Property rdf:type rdfs:Class .
rdf:Statement rdf:type rdfs:Class .
rdfs:Proposition rdf:type rdfs:Class .
rdfs:domain rdf:type rdf:Property .
rdfs:range rdf:type rdf:Property .
rdfs:subPropertyOf rdf:type rdf:Property .
rdfs:subClassOf rdf:type rdf:Property .
rdfs:member rdf:type rdf:Property .
rdfs:seeAlso rdf:type rdf:Property .
rdfs:isDefinedBy rdf:type rdf:Property .
rdfs:comment rdf:type rdf:Property .
rdfs:label rdf:type rdf:Property .
";

/// Chaque triplet axiomatique de la norme est entraîné par le graphe vide, un à un.
#[test]
fn every_axiomatic_triple_is_entailed_by_the_empty_graph() {
    let entailed = |regime: Regime, conclusion: &Triple| {
        entails(&[], std::slice::from_ref(conclusion), regime, &Recognized::none()) == Verdict::Entailed
    };
    let rdf = turtle(RDF_AXIOMS);
    assert_eq!(rdf.len(), 11);
    for axiom in &rdf {
        assert!(entailed(Regime::Rdf, axiom), "RDF : {axiom}");
        assert!(entailed(Regime::Rdfs, axiom), "RDFS : {axiom}");
        assert!(!entailed(Regime::Simple, axiom) && !entailed(Regime::RhoDf, axiom), "{axiom}");
    }
    let rdfs = turtle(RDFS_AXIOMS);
    assert_eq!(rdfs.len(), 41 + 6);
    for axiom in &rdfs {
        assert!(entailed(Regime::Rdfs, axiom), "RDFS : {axiom}");
        assert!(!entailed(Regime::Rdf, axiom), "RDF n'entraîne pas {axiom}");
    }
    for valid in &turtle(RDFS_VALID) {
        assert!(entailed(Regime::Rdfs, valid), "RDFS : {valid}");
    }
    // La table de la théorie n'a ni plus ni moins d'axiomes que la norme (hors rdf:_n :
    // 9 pour RDF, 41 pour RDFS).
    let mut table = TermTable::new(Recognized::base());
    let theory = Theory::new(Regime::Rdfs, &Recognized::base(), &mut table);
    let ground = theory.seed.iter().filter(|triple| triple.iter().all(|&term| !theory.witnesses.contains(term))).count();
    // … plus les trois triplets `d rdf:type rdfs:Datatype` de la règle rdfs1.
    assert_eq!(ground, 9 + 41 + 3);
}

// ----- Graphes du W3C ----------------------------------------------------------------------

fn rdf_files(directory: &Path, found: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rdf_files(&path, found);
        } else if matches!(path.extension().and_then(|e| e.to_str()), Some("ttl" | "nt" | "rdf")) {
            found.push(path);
        }
    }
}

/// CA-INF-03, sur les graphes des tests du W3C : chaque fermeture cohérente satisfait
/// les conditions sémantiques normatives.
#[test]
fn closures_of_w3c_graphs_are_models() {
    let root = default_test_root();
    if !root.is_dir() {
        eprintln!("suites W3C absentes de {} : test sans objet", root.display());
        return;
    }
    let mut files = Vec::new();
    for directory in ["rdf/rdf11/rdf-mt", "rdf/rdf12/rdf-semantics", "sparql/sparql11/entailment"] {
        rdf_files(&root.join(directory), &mut files);
    }
    files.sort();
    let numeric = Recognized::sparql_d();
    let (mut checked, mut inconsistent) = (0, 0);
    for path in &files {
        if path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("manifest")) {
            continue;
        }
        let Some(format) = RdfFormat::from_path(path) else { continue };
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        let Ok(parsed) = rusted_io::parse_to_vec(format, &text, Some("http://example.org/base")) else { continue };
        let graph: Vec<Triple> = parsed.into_iter().map(Quad::into_triple).collect();
        for regime in [Regime::Rdf, Regime::Rdfs] {
            for recognized in [Recognized::none(), numeric.clone()] {
                let closure = GraphClosure::new(&graph, regime, &recognized);
                if closure.contradiction.is_some() {
                    inconsistent += 1;
                    continue;
                }
                checked += 1;
                let found = violations(&closure);
                assert!(found.is_empty(), "{} sous {regime:?} : {found:#?}", path.display());
            }
        }
    }
    assert!(checked > 400, "{checked} fermetures contrôlées seulement ({} fichiers)", files.len());
    assert!(inconsistent > 0, "les suites contiennent des graphes incohérents");
}

// ----- Second calcul par le moteur SPARQL --------------------------------------------------

/// Profondeur d'imbrication des termes-triplets que la traduction SPARQL explore ; les
/// graphes aléatoires n'en dépassent pas deux.
const NESTING: usize = 3;

struct Translator<'a> {
    table: &'a TermTable,
}

impl Translator<'_> {
    fn term(&self, term: u64) -> String {
        match self.table.entry(term) {
            Entry::Witness(number) => format!("_:temoin{number}"),
            _ => self.table.decode(term).expect("terme écrivable").to_string(),
        }
    }

    fn atom(&self, atom: Atom) -> String {
        match atom {
            Atom::Var(variable) => format!("?v{variable}"),
            Atom::Const(term) => self.term(term),
        }
    }

    fn pattern(&self, pattern: &Pattern) -> String {
        format!("{} {} {} .", self.atom(pattern.s), self.atom(pattern.p), self.atom(pattern.o))
    }

    /// Traduit une règle en mises à jour `INSERT { tête } WHERE { corps }` : une par
    /// façon, pour un terme, d'apparaître dans un autre (lui-même, ou composant d'un
    /// terme-triplet à une profondeur donnée).
    fn updates(&self, rule: &Rule) -> Vec<String> {
        // Chaque prémisse donne une ou plusieurs écritures ; une mise à jour par combinaison.
        let mut bodies: Vec<String> = vec![String::new()];
        for premise in &rule.body {
            let alternatives: Vec<String> = match *premise {
                Premise::Triple(pattern) => vec![self.pattern(&pattern)],
                Premise::TripleTerm { term, s, p, o } => vec![format!(
                    "FILTER(isTRIPLE(?v{term})) BIND(SUBJECT(?v{term}) AS ?v{s}) BIND(PREDICATE(?v{term}) AS ?v{p}) BIND(OBJECT(?v{term}) AS ?v{o})"
                )],
                Premise::Appears { within, term } => {
                    // Le terme lui-même ; puis, de proche en proche le long de la chaîne
                    // des objets (seul l'objet d'un terme-triplet peut en être un), le
                    // sujet, le prédicat et l'objet de chaque terme-triplet rencontré.
                    let mut alternatives = vec![format!("BIND(?v{within} AS ?v{term})")];
                    let mut descent = String::new();
                    let mut holder = format!("?v{within}");
                    for depth in 0..NESTING {
                        for part in ["SUBJECT", "PREDICATE", "OBJECT"] {
                            alternatives.push(format!("{descent}FILTER(isTRIPLE({holder})) BIND({part}({holder}) AS ?v{term})"));
                        }
                        let next = format!("?n{within}x{term}x{depth}");
                        descent.push_str(&format!("FILTER(isTRIPLE({holder})) BIND(OBJECT({holder}) AS {next}) "));
                        holder = next;
                    }
                    alternatives
                }
                Premise::Datatype { literal, datatype } => {
                    let recognized: Vec<String> =
                        self.table.recognized().iter().map(|datatype| format!("<{}>", datatype.iri())).collect();
                    vec![format!(
                        "FILTER(isLITERAL(?v{literal})) BIND(DATATYPE(?v{literal}) AS ?v{datatype}) FILTER(?v{datatype} IN ({}))",
                        recognized.join(", ")
                    )]
                }
                Premise::Iri(variable) => vec![format!("FILTER(isIRI(?v{variable}))")],
            };
            bodies = bodies
                .iter()
                .flat_map(|body| alternatives.iter().map(move |alternative| format!("{body}{alternative} ")))
                .collect();
        }
        let head: Vec<String> = rule.head.iter().map(|pattern| self.pattern(pattern)).collect();
        bodies.iter().map(|body| format!("INSERT {{ {} }} WHERE {{ {body}}}", head.join(" "))).collect()
    }
}

/// Fermeture en triplets ordinaires, par le moteur de règles ; et la même, par le moteur
/// SPARQL rejouant les règles traduites jusqu'à ce qu'un tour n'ajoute rien.
fn both_closures(graph: &[Triple], regime: Regime) -> (Vec<Quad>, Vec<Quad>) {
    let recognized = rusted_inference::entail::effective_recognized(regime, &Recognized::none());
    let mut table = TermTable::new(recognized.clone());
    let theory = Theory::new(regime, &recognized, &mut table);
    let explicit = TripleSet::from_triples(table.intern_graph(graph));
    let mut seed = theory.seed.clone();
    for index in 0..table.len() {
        let term = index as u64 + 1;
        if matches!(table.entry(term), Entry::Iri(iri) if container_membership_index(iri).is_some()) {
            seed.extend(theory.membership_axioms(term));
        }
    }
    seed.sort_unstable();
    seed.dedup();

    // Moteur de règles, en triplets ordinaires.
    let mut derived = TripleSet::from_triples(seed.iter().copied().filter(|triple| !explicit.contains(triple)).collect());
    Saturation { rules: &theory.rules, terms: &table, fixed: &[&explicit], ordinary: true }.run_to_completion(&mut derived);
    let translator = Translator { table: &table };
    // Les étiquettes des nœuds anonymes sont celles de la table des deux côtés d'un même
    // document : on écrit tout en un seul texte pour chaque côté.
    let document = |triples: &mut dyn Iterator<Item = [u64; 3]>| -> String {
        triples.map(|[s, p, o]| format!("{} {} {} .\n", translator.term(s), translator.term(p), translator.term(o))).collect()
    };
    let engine_text = document(&mut explicit.iter().chain(derived.iter()));
    let engine: Vec<Quad> = quads(rusted_inference::testing::turtle(&engine_text));

    // Moteur SPARQL : le graphe et l'amorce, puis les règles en boucle.
    let store = Store::new();
    let start = document(&mut explicit.iter().chain(seed.iter().copied()));
    store.load_str(&start, RdfFormat::Turtle, &LoadOptions::default()).expect("chargement de l'amorce");
    let updates: Vec<String> = theory.rules.iter().flat_map(|rule| translator.updates(rule)).collect();
    loop {
        let before = store.len();
        for update in &updates {
            store.update(update).unwrap_or_else(|error| panic!("{error}\n{update}"));
        }
        if store.len() == before {
            break;
        }
    }
    let mut out = Vec::new();
    store.dump(&mut out, RdfFormat::NTriples, None).expect("export");
    let sparql = rusted_io::parse_to_vec(RdfFormat::NTriples, &String::from_utf8(out).expect("UTF-8"), None).expect("N-Triples");
    (engine, sparql)
}

/// CA-INF-04 : deux moteurs d'appariement indépendants, une même table de règles, une
/// même fermeture.
#[test]
fn rules_replayed_by_the_sparql_engine_give_the_same_closure() {
    let mut derived_total = 0usize;
    for seed in 0..cases(40) {
        for (regime, profile) in [(Regime::Rdfs, Profile::Free), (Regime::Rdf, Profile::Free), (Regime::RhoDf, Profile::Rdf11)] {
            let mut random = Random::new(seed);
            let size = 3 + random.below(14);
            let graph = random_graph(&mut random, profile, size);
            let (engine, sparql) = both_closures(&graph, regime);
            derived_total += engine.len() - graph.len();
            if !are_isomorphic(&engine, &sparql) {
                // Les triplets sans nœud anonyme se comparent directement : ils situent l'écart.
                let ground = |quads: &[Quad]| -> std::collections::BTreeSet<String> {
                    quads.iter().map(ToString::to_string).filter(|line| !line.contains("_:")).collect()
                };
                let (engine_ground, sparql_ground) = (ground(&engine), ground(&sparql));
                panic!(
                    "graine {seed}, {regime:?} : {} triplets par le moteur de règles, {} par le moteur SPARQL\n{}\n\
                     moteur de règles seul : {:#?}\nmoteur SPARQL seul : {:#?}",
                    engine.len(),
                    sparql.len(),
                    show(&graph),
                    engine_ground.difference(&sparql_ground).collect::<Vec<_>>(),
                    sparql_ground.difference(&engine_ground).collect::<Vec<_>>()
                );
            }
        }
    }
    assert!(derived_total as u64 > 100 * cases(40), "{derived_total} triplets déduits seulement");
}

// ----- Moteur de requêtes contre procédure de la norme -------------------------------------

fn store_of(graph: &[Triple]) -> Store {
    let store = Store::new();
    store.load_str(&show(graph), RdfFormat::NTriples, &LoadOptions::default()).expect("chargement");
    store
}

fn under(regime: Entailment) -> QueryOptions {
    QueryOptions { entailment: Some(regime), ..QueryOptions::default() }
}

fn solutions(store: &Store, regime: Entailment, query: &str) -> Result<Vec<Quad>, rusted_store::Error> {
    match store.query_with(query, &under(regime))? {
        QueryResults::Solutions { rows, .. } => Ok(rows
            .into_iter()
            .filter_map(|row| {
                let mut terms = row.into_iter();
                let subject = terms.next()??.into_subject()?;
                let Term::NamedNode(predicate) = terms.next()?? else { return None };
                Some(Triple::new(subject, predicate, terms.next()??).in_graph(GraphName::DefaultGraph))
            })
            .collect()),
        other => panic!("solutions attendues, obtenu {other:?}"),
    }
}

/// Tout ce qu'une requête voit d'un graphe sous un régime est exactement la partie
/// visible de la fermeture calculée hors du magasin — et chaque triplet une seule fois.
#[test]
fn the_query_engine_sees_exactly_the_closure() {
    let regimes = [
        (Entailment::Rdf, Regime::Rdf, Recognized::none()),
        (Entailment::Rdfs, Regime::Rdfs, Recognized::none()),
        (Entailment::RhoDf, Regime::RhoDf, Recognized::none()),
        (Entailment::D, Regime::Rdfs, Recognized::sparql_d()),
    ];
    let (mut compared, mut refused) = (0, 0);
    for seed in 0..cases(120) {
        let mut random = Random::new(seed);
        let size = 3 + random.below(22);
        let graph = random_graph(&mut random, Profile::Free, size);
        let store = store_of(&graph);
        for (entailment, regime, recognized) in &regimes {
            let closure = GraphClosure::new(&graph, *regime, recognized);
            let answer = solutions(&store, *entailment, "SELECT ?s ?p ?o WHERE { ?s ?p ?o }");
            match (&closure.contradiction, answer) {
                (Some(_), Err(rusted_store::Error::Evaluation(rusted_store::EvalError::Inconsistent(_)))) => refused += 1,
                (None, Ok(found)) => {
                    compared += 1;
                    let expected = quads(closure.visible());
                    let mut distinct = found.clone();
                    distinct.sort_by_key(|quad| quad.to_string());
                    distinct.dedup();
                    assert_eq!(distinct.len(), found.len(), "graine {seed}, {entailment} : un triplet est rendu deux fois");
                    assert!(
                        are_isomorphic(&expected, &found),
                        "graine {seed}, {entailment} : {} triplets attendus, {} obtenus\n{}",
                        expected.len(),
                        found.len(),
                        show(&graph)
                    );
                }
                (contradiction, answer) => {
                    panic!("graine {seed}, {entailment} : cohérence jugée différemment — {contradiction:?} / {answer:?}\n{}", show(&graph))
                }
            }
        }
    }
    assert!(compared as u64 > 3 * cases(120), "{compared} comparaisons, {refused} refus");
    // Les graphes aléatoires sont rarement incohérents : en voici qui le sont, que le
    // moteur de requêtes doit refuser quand la procédure de la norme les juge tels.
    let inconsistent = [
        "ex:p rdfs:range rdf:langString . ex:a ex:p \"a\" .",
        "ex:a rdf:type xsd:string , rdf:langString .",
        "xsd:string rdfs:subClassOf rdf:langString .",
        "rdf:type rdfs:range xsd:string .",
        "ex:a ex:p \"nul\\u0000\" .",
    ];
    for text in inconsistent {
        let graph = turtle(text);
        let store = store_of(&graph);
        for (entailment, regime, recognized) in &regimes {
            let expected = GraphClosure::new(&graph, *regime, recognized).contradiction.is_some();
            let refused = matches!(
                solutions(&store, *entailment, "SELECT ?s ?p ?o WHERE { ?s ?p ?o }"),
                Err(rusted_store::Error::Evaluation(rusted_store::EvalError::Inconsistent(_)))
            );
            assert_eq!(refused, expected, "{text} sous {entailment}");
            assert_eq!(expected, *regime != Regime::RhoDf && (*regime == Regime::Rdfs || text.contains("nul") || text.contains("ex:a rdf:type")), "{text} sous {entailment}");
        }
    }
}

/// `ASK { s p o }` répond comme la procédure de la norme, qui ferme le graphe vers le
/// triplet demandé — y compris pour des IRI et des `rdf:_n` absents du graphe.
#[test]
fn ask_agrees_with_entailment_towards_the_triple() {
    let regimes = [(Entailment::Rdf, Regime::Rdf), (Entailment::Rdfs, Regime::Rdfs), (Entailment::RhoDf, Regime::RhoDf)];
    let (mut yes, mut asked) = (0u64, 0u64);
    for seed in 0..cases(120) {
        let mut random = Random::new(seed);
        let size = 3 + random.below(22);
        let graph = random_graph(&mut random, Profile::Free, size);
        let store = store_of(&graph);
        let mut probes = Random::new(seed ^ 0x5EED);
        for (entailment, regime) in regimes {
            if GraphClosure::new(&graph, regime, &Recognized::none()).contradiction.is_some() {
                continue;
            }
            for _ in 0..25 {
                let probe = random_probe(&mut probes);
                let expected = entails(&graph, std::slice::from_ref(&probe), regime, &Recognized::none()) == Verdict::Entailed;
                let query = format!("ASK {{ {} {} {} }}", probe.subject, probe.predicate, probe.object);
                let actual = match store.query_with(&query, &under(entailment)) {
                    Ok(QueryResults::Boolean(value)) => value,
                    other => panic!("{query} : {other:?}"),
                };
                assert_eq!(actual, expected, "graine {seed}, {entailment}, {query}\n{}", show(&graph));
                asked += 1;
                yes += u64::from(expected);
            }
        }
    }
    assert!(yes > asked / 100 && yes < asked, "{yes} réponses positives sur {asked}");
}

/// Le régime D reconnaît les types numériques : ses réponses sont celles de la
/// fermeture RDFS calculée en reconnaissant ces types.
#[test]
fn d_regime_recognizes_the_documented_datatypes() {
    let recognized = Recognized::sparql_d();
    for datatype in [Datatype::Integer, Datatype::Decimal, Datatype::Double, Datatype::Float, Datatype::Boolean, Datatype::UnsignedByte] {
        assert!(recognized.contains(datatype));
    }
    assert!(!recognized.contains(Datatype::Json) && !recognized.contains(Datatype::XmlLiteral));
    assert_eq!(Entailment::D.recognized(), recognized);
}
