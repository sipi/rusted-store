//! Entrées pathologiques : textes très imbriqués, très longs ou très coûteux.
//!
//! Aucune entrée ne doit interrompre le processus. Un débordement de pile ne se
//! rattrape pas : s'il s'en produisait un, c'est tout ce programme de test qui
//! s'arrêterait. Chaque cas s'exécute donc dans un fil à petite pile (la pile que
//! l'API demande à ses appelants : 256 Kio, plus de quoi faire tourner le test).

use rusted_store::{Error, EvalError, QueryResults, RdfFormat, Store, StoreOptions};
use std::time::{Duration, Instant};

const PREFIX: &str = "PREFIX : <http://e/> ";

fn on_small_stack<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(320 << 10)
        .spawn(work)
        .expect("création du fil")
        .join()
        .expect("le cas de test a paniqué")
}

fn store() -> Store {
    let store = Store::with_options(StoreOptions { timeout: Some(Duration::from_secs(20)), ..Default::default() });
    store
        .update(&format!(
            "{PREFIX} INSERT DATA {{ :a :p :b . :b :p :c . :c :p :a . :a :n 1 . :a :s \"{}c\" }}",
            "a".repeat(60)
        ))
        .unwrap();
    store
}

fn nest(open: &str, inner: &str, close: &str, depth: usize) -> String {
    let mut text = String::with_capacity(depth * (open.len() + close.len()) + inner.len());
    (0..depth).for_each(|_| text.push_str(open));
    text.push_str(inner);
    (0..depth).for_each(|_| text.push_str(close));
    text
}

fn chain(item: impl Fn(usize) -> String, separator: &str, count: usize) -> String {
    (0..count).map(item).collect::<Vec<_>>().join(separator)
}

/// Nombre de solutions, ou message d'erreur.
fn rows(store: &Store, query: &str) -> Result<usize, String> {
    match store.query(query) {
        Ok(QueryResults::Solutions { rows, .. }) => Ok(rows.len()),
        Ok(_) => Ok(0),
        Err(error) => Err(error.to_string()),
    }
}

/// Requêtes dont l'imbrication vaut `depth`, une par construction récursive.
fn nested_queries(depth: usize) -> Vec<(&'static str, String)> {
    vec![
        ("groupes", format!("{PREFIX} SELECT * WHERE {}", nest("{", "?s ?p ?o", "}", depth))),
        ("parenthèses", format!("{PREFIX} SELECT * WHERE {{ ?s ?p ?o FILTER{} }}", nest("(", "1", ")", depth))),
        ("négations", format!("{PREFIX} SELECT * WHERE {{ ?s ?p ?o FILTER({}true) }}", "!".repeat(depth))),
        ("chemins", format!("{PREFIX} SELECT * WHERE {{ ?s {} ?o }}", nest("(", ":p", ")", depth))),
        ("chemins étoilés", format!("{PREFIX} SELECT * WHERE {{ :zz {} ?o }}", nest("(", ":p", ")?", depth))),
        ("termes-triplets", format!("{PREFIX} SELECT * WHERE {{ ?s ?p {} }}", nest("<<( :a :p ", ":b", " )>>", depth))),
        ("triplets réifiés", format!("{PREFIX} SELECT * WHERE {{ {} :p :o }}", nest("<< :a :p ", ":b", " >>", depth))),
        ("collections", format!("{PREFIX} SELECT * WHERE {{ ?s ?p {} }}", nest("(", "1", ")", depth))),
        ("nœuds anonymes", format!("{PREFIX} SELECT * WHERE {{ ?s ?p {} }}", nest("[ :p ", "1", " ]", depth))),
        ("annotations", format!("{PREFIX} SELECT * WHERE {{ ?s :p 1 {} }}", nest("{| :p 1 ", "", " |}", depth))),
        ("sous-requêtes", format!("{PREFIX} SELECT * WHERE {}", nest("{ SELECT * WHERE ", "{ ?s ?p ?o }", " }", depth))),
        ("EXISTS", format!("{PREFIX} SELECT * WHERE {{ ?s ?p ?o {} }}", nest(" FILTER EXISTS { ?s ?p ?o", "", " }", depth))),
        ("GRAPH", format!("{PREFIX} SELECT * WHERE {}", nest("{ GRAPH ?g ", "{ ?s ?p ?o }", " }", depth))),
        ("OPTIONAL", format!("{PREFIX} SELECT * WHERE {}", nest("{ ?s ?p ?o OPTIONAL ", "{ ?s ?p ?o }", " }", depth))),
        ("appels", format!("{PREFIX} SELECT ({} AS ?x) WHERE {{}}", nest("STR(", "1", ")", depth))),
        ("IF", format!("{PREFIX} SELECT ({} AS ?x) WHERE {{}}", nest("IF(true, ", "1", ", 0)", depth))),
        ("termes-triplets calculés", format!("{PREFIX} SELECT ({} AS ?x) WHERE {{}}", nest("<<( :a :p ", "1", " )>>", depth))),
        ("VALUES", format!("{PREFIX} SELECT * WHERE {{ VALUES ?x {{ {} }} }}", nest("<<( :a :p ", "1", " )>>", depth))),
    ]
}

#[test]
fn deeply_nested_queries_are_rejected_not_fatal() {
    on_small_stack(|| {
        let store = store();
        // Imbrication modérée : acceptée (analyse sur place).
        for (name, query) in nested_queries(10) {
            assert!(rows(&store, &query).is_ok(), "{name} : {:?}", rows(&store, &query));
        }
        // Imbrication forte mais admise : analyse et évaluation dans des fils dédiés.
        for (name, query) in nested_queries(60) {
            assert!(rows(&store, &query).is_ok(), "{name} : {:?}", rows(&store, &query));
        }
        // Au-delà de la limite : erreur de syntaxe, quelle que soit la démesure.
        for depth in [200, 100_000] {
            for (name, query) in nested_queries(depth) {
                match store.query(&query) {
                    Err(Error::Syntax(error)) => {
                        assert!(error.to_string().contains("imbriqué"), "{name} : {error}")
                    }
                    other => panic!("{name} à {depth} niveaux : {:?}", other.map(|_| ())),
                }
            }
        }
        // Mises à jour.
        let deep = nest("<<( :a :p ", ":b", " )>>", 100_000);
        assert!(matches!(store.update(&format!("{PREFIX} INSERT DATA {{ :s :p {deep} }}")), Err(Error::Syntax(_))));
        let deep = nest("{", "?s ?p ?o", "}", 100_000);
        assert!(matches!(
            store.update(&format!("{PREFIX} INSERT {{ ?s :q ?o }} WHERE {deep}")),
            Err(Error::Syntax(_))
        ));
        let deep = nest("(", "1", ")", 100_000);
        assert!(matches!(store.update(&format!("{PREFIX} INSERT DATA {{ :s :p {deep} }}")), Err(Error::Syntax(_))));
        assert_eq!(store.len(), 5, "aucune de ces mises à jour n'a été appliquée");
    });
}

#[test]
fn long_flat_queries_are_evaluated() {
    on_small_stack(|| {
        let store = store();
        let n = 20_000;
        // Opérations associatives ou listes : aucune limite de longueur autre que le
        // nombre de motifs.
        let cases: Vec<(&str, String, usize)> = vec![
            (
                "motif de base en chaîne",
                format!("{PREFIX} SELECT * WHERE {{ {} }}", chain(|i| format!("?s{i} :p ?s{} .", i + 1), " ", n)),
                3,
            ),
            (
                "motif de base en étoile",
                format!("{PREFIX} SELECT * WHERE {{ {} }}", chain(|i| format!(":a :n ?n{i} ."), " ", n)),
                1,
            ),
            ("triplets clos", format!("{PREFIX} SELECT * WHERE {{ {} }}", ":a :p :b . ".repeat(n)), 1),
            ("filtres", format!("{PREFIX} SELECT * WHERE {{ ?s ?p ?o {} }}", "FILTER(true) ".repeat(n)), 5),
            (
                "conjonction",
                format!("{PREFIX} SELECT * WHERE {{ ?s ?p ?o FILTER({}) }}", chain(|_| "true".into(), " && ", n)),
                5,
            ),
            (
                "disjonction",
                format!("{PREFIX} SELECT * WHERE {{ ?s ?p ?o FILTER({} || true) }}", chain(|_| "false".into(), " || ", n)),
                5,
            ),
            (
                "unions",
                format!("{PREFIX} SELECT * WHERE {{ {} }}", chain(|_| "{ ?s :p ?o }".into(), " UNION ", n)),
                3 * n,
            ),
            (
                "alternative de chemins",
                format!("{PREFIX} SELECT * WHERE {{ :a {} ?o }}", chain(|_| ":p".into(), "|", n)),
                n,
            ),
            (
                "séquence de chemins",
                format!("{PREFIX} SELECT * WHERE {{ :a {} ?o }}", chain(|_| ":p".into(), "/", 3 * 1000)),
                1,
            ),
            (
                "séquence sous étoile",
                format!("{PREFIX} SELECT * WHERE {{ :a ({})* :a }}", chain(|_| ":p".into(), "/", 300)),
                1,
            ),
            (
                "liste IN",
                format!("{PREFIX} SELECT * WHERE {{ ?s :n ?o FILTER(?o IN ({})) }}", chain(|i| (i % 7).to_string(), ", ", n)),
                1,
            ),
            ("VALUES", format!("{PREFIX} SELECT * WHERE {{ VALUES ?x {{ {} }} }}", "1 ".repeat(n)), n),
            (
                "expressions projetées",
                format!("{PREFIX} SELECT {} WHERE {{ ?s ?p ?o }}", chain(|i| format!("({i} AS ?v{i})"), " ", n)),
                5,
            ),
            ("critères de tri", format!("{PREFIX} SELECT * WHERE {{ ?s ?p ?o }} ORDER BY {}", "?s ".repeat(n)), 5),
        ];
        for (name, query, expected) in cases {
            assert_eq!(rows(&store, &query), Ok(expected), "{name}");
        }
        // Les valeurs sont celles qu'on attend, pas seulement leur nombre.
        let sum = format!("{PREFIX} SELECT ({} AS ?x) WHERE {{}}", chain(|_| "1".into(), " + ", 1000));
        match store.query(&sum).unwrap() {
            QueryResults::Solutions { rows, .. } => {
                assert_eq!(rows[0][0].as_ref().unwrap().to_string(), "\"1000\"^^<http://www.w3.org/2001/XMLSchema#integer>")
            }
            _ => unreachable!(),
        }
        // Mises à jour volumineuses : les données ne comptent pas parmi les motifs.
        store.update(&format!("{PREFIX} INSERT DATA {{ {} }}", chain(|i| format!(":s{i} :q {i} ."), " ", 150_000))).unwrap();
        assert_eq!(store.len(), 150_005);
        store.update(&format!("{PREFIX} {}", chain(|i| format!("DELETE DATA {{ :s{i} :q {i} }}"), " ; ", 30_000))).unwrap();
        assert_eq!(store.len(), 120_005);
        store
            .update(&format!("{PREFIX} DELETE WHERE {{ {} }}", chain(|i| format!(":s{} :q ?o{i} .", 30_000 + i), " ", n)))
            .unwrap();
        assert_eq!(store.len(), 100_005);
    });
}

#[test]
fn chains_and_sizes_beyond_the_limits_are_rejected() {
    on_small_stack(|| {
        let store = store();
        let too_deep = |query: String, name: &str| match store.query(&query) {
            Err(Error::Syntax(error)) => assert!(error.to_string().contains("trop profonde"), "{name} : {error}"),
            other => panic!("{name} : {:?}", other.map(|_| ())),
        };
        let n = 20_000;
        // Chaînes non associatives : chaque maillon approfondit l'arbre.
        too_deep(format!("{PREFIX} SELECT * WHERE {{ ?s :p ?o {} }}", " OPTIONAL { ?o :p ?z }".repeat(n)), "OPTIONAL");
        too_deep(format!("{PREFIX} SELECT * WHERE {{ ?s :p ?o {} }}", " MINUS { :zz :p ?o }".repeat(n)), "MINUS");
        too_deep(format!("{PREFIX} SELECT * WHERE {{ {} }}", chain(|i| format!("BIND({i} AS ?v{i})"), " ", n)), "BIND");
        too_deep(format!("{PREFIX} SELECT * WHERE {{ {} }}", "{ :a :p ?o } ".repeat(n)), "groupes");
        too_deep(format!("{PREFIX} SELECT ({} AS ?x) WHERE {{}}", chain(|_| "1".into(), " + ", n)), "additions");
        too_deep(format!("{PREFIX} SELECT ({} AS ?x) WHERE {{}}", chain(|_| "1".into(), " * ", n)), "produits");
        // Les mêmes chaînes, sous la limite, sont évaluées.
        for (name, query, expected) in [
            ("OPTIONAL", format!("{PREFIX} SELECT * WHERE {{ ?s :p ?o {} }}", " OPTIONAL { ?o :p ?z }".repeat(900)), 3),
            ("BIND", format!("{PREFIX} SELECT * WHERE {{ {} }}", chain(|i| format!("BIND({i} AS ?v{i})"), " ", 900)), 1),
            ("groupes", format!("{PREFIX} SELECT * WHERE {{ {} }}", "{ :a :p ?o } ".repeat(900)), 1),
            ("MINUS", format!("{PREFIX} SELECT * WHERE {{ ?s :p ?o {} }}", " MINUS { :zz :p ?o }".repeat(900)), 3),
        ] {
            assert_eq!(rows(&store, &query), Ok(expected), "{name}");
        }
        // Trop de motifs.
        let huge = format!("{PREFIX} SELECT * WHERE {{ {} }}", ":a :p :b . ".repeat(150_000));
        match store.query(&huge) {
            Err(Error::Syntax(error)) => assert!(error.to_string().contains("trop complexe"), "{error}"),
            other => panic!("{:?}", other.map(|_| ())),
        }
    });
}

#[test]
fn deeply_nested_documents_are_rejected_not_fatal() {
    on_small_stack(|| {
        let store = store();
        let depth = 100_000;
        let rdf = "xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns:e=\"http://e/\"";
        let documents = [
            (RdfFormat::Turtle, format!("<http://e/s> <http://e/p> {} .", nest("(", "1", ")", depth))),
            (RdfFormat::Turtle, format!("<http://e/s> <http://e/p> {} .", nest("[ <http://e/p> ", "1", " ]", depth))),
            (
                RdfFormat::Turtle,
                format!("<http://e/s> <http://e/p> {} .", nest("<<( <http://e/a> <http://e/p> ", "1", " )>>", depth)),
            ),
            (RdfFormat::Turtle, format!("{} <http://e/p> 1 .", nest("<< <http://e/a> <http://e/p> ", "1", " >>", depth))),
            (RdfFormat::Turtle, format!("<http://e/s> <http://e/p> 1 {} .", nest("{| <http://e/p> 1 ", "", " |}", depth))),
            (RdfFormat::TriG, format!("<http://e/g> {{ <http://e/s> <http://e/p> {} . }}", nest("(", "1", ")", depth))),
            (
                RdfFormat::NTriples,
                format!("<http://e/s> <http://e/p> {} .", nest("<<( <http://e/a> <http://e/p> ", "\"1\"", " )>>", depth)),
            ),
            (
                RdfFormat::NQuads,
                format!("<http://e/s> <http://e/p> {} <http://e/g> .", nest("<<( <http://e/a> <http://e/p> ", "\"1\"", " )>>", depth)),
            ),
            (
                RdfFormat::RdfXml,
                format!("<rdf:RDF {rdf}>{}</rdf:RDF>", nest("<rdf:Description><e:p>", "", "</e:p></rdf:Description>", depth)),
            ),
            (
                RdfFormat::RdfXml,
                format!(
                    "<rdf:RDF {rdf}><rdf:Description><e:p rdf:parseType=\"Literal\">{}</e:p></rdf:Description></rdf:RDF>",
                    nest("<a>", "", "</a>", depth)
                ),
            ),
        ];
        for (format, document) in documents {
            match store.load_str(&document, format, &Default::default()) {
                Err(Error::Syntax(error)) => assert!(error.to_string().contains("imbriqué"), "{format:?} : {error}"),
                other => panic!("{format:?} : {other:?}"),
            }
        }
        assert_eq!(store.len(), 5);
    });
}

/// Le temps de lecture d'un document croît comme sa taille, quelle que soit sa forme.
/// Les formes ci-dessous tiennent en quelques mégaoctets ; lues naïvement, elles
/// coûtent un temps quadratique — des minutes au lieu d'une fraction de seconde.
#[test]
fn wide_documents_are_read_in_linear_time() {
    const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
    const N: usize = 60_000;
    let declarations: String = (0..N).map(|i| format!(" xmlns:p{i}='http://e/{i}/'")).collect();
    let prefixed_attributes: String = (0..N).map(|i| format!(" p{i}:a='1'")).collect();
    let documents = [
        // Document XML écrit sur une seule ligne : la colonne de chaque élément ne se
        // recompte pas depuis le début de la ligne.
        (
            "une seule ligne",
            RdfFormat::RdfXml,
            format!(
                "<rdf:RDF xmlns:rdf='{RDF}' xmlns:n='http://e/'><rdf:Description rdf:about='http://e/s'>{}</rdf:Description></rdf:RDF>",
                (0..200_000).map(|i| format!("<n:p>{i}</n:p>")).collect::<String>()
            ),
            200_000,
        ),
        // Des dizaines de milliers de préfixes : déclarés par la balise même qui porte
        // autant d'attributs préfixés, puis employés chacun par un élément.
        (
            "attributs préfixés",
            RdfFormat::RdfXml,
            format!("<rdf:RDF xmlns:rdf='{RDF}'{declarations}><rdf:Description rdf:about='http://e/s'{prefixed_attributes}/></rdf:RDF>"),
            N,
        ),
        (
            "éléments préfixés",
            RdfFormat::RdfXml,
            format!(
                "<rdf:RDF xmlns:rdf='{RDF}'{declarations}><rdf:Description rdf:about='http://e/s'>{}</rdf:Description></rdf:RDF>",
                (0..N).map(|i| format!("<p{i}:a>1</p{i}:a>")).collect::<String>()
            ),
            N,
        ),
        // 100 000 attributs de propriété sur un même nœud (recherche des doublons).
        (
            "attributs de propriété",
            RdfFormat::RdfXml,
            format!(
                "<rdf:RDF xmlns:rdf='{RDF}' xmlns:n='http://e/'><rdf:Description rdf:about='http://e/s'{}/></rdf:RDF>",
                (0..100_000).map(|i| format!(" n:a{i}='1'")).collect::<String>()
            ),
            100_000,
        ),
        // Littéral XML dont la forme canonique rend des dizaines de milliers de préfixes.
        (
            "littéral XML",
            RdfFormat::RdfXml,
            format!(
                "<rdf:RDF xmlns:rdf='{RDF}' xmlns:n='http://e/'{declarations}><rdf:Description rdf:about='http://e/s'>\
                 <n:p rdf:parseType='Literal'><n:x{prefixed_attributes}>{}</n:x></n:p></rdf:Description></rdf:RDF>",
                (0..N).map(|i| format!("<p{i}:k/>")).collect::<String>()
            ),
            1,
        ),
        // Turtle : autant de préfixes, puis une seule ligne de 200 000 triplets.
        (
            "préfixes Turtle",
            RdfFormat::Turtle,
            (0..N).map(|i| format!("@prefix p{i}: <http://e/{i}/> . p{i}:s p{i}:p p{i}:o .\n")).collect(),
            N,
        ),
        (
            "Turtle sur une ligne",
            RdfFormat::Turtle,
            (0..200_000).map(|i| format!("<http://e/s{i}> <http://e/p> {i} . ")).collect(),
            200_000,
        ),
    ];
    for (label, format, document, expected) in documents {
        assert!(document.len() < 16 << 20, "{label} : {} octets", document.len());
        let store = Store::new();
        let started = Instant::now();
        store.load_str(&document, format, &Default::default()).unwrap_or_else(|error| panic!("{label} : {error}"));
        assert!(started.elapsed() < Duration::from_secs(8), "{label} : {:?}", started.elapsed());
        assert_eq!(store.len(), expected, "{label}");
    }
}

/// Un terme-triplet peut être approfondi d'un niveau par mise à jour : la profondeur
/// des termes calculés est bornée, pour que tout terme enregistré reste lisible.
#[test]
fn computed_triple_terms_have_bounded_depth() {
    on_small_stack(|| {
        let store = Store::new();
        store.update(&format!("{PREFIX} INSERT DATA {{ :x :v 0 }}")).unwrap();
        let wrap = format!(
            "{PREFIX} DELETE {{ :x :v ?t }} INSERT {{ :x :v ?u }} WHERE {{ :x :v ?t BIND(TRIPLE(:a, :p, ?t) AS ?u) }}"
        );
        // En une seule requête de 100 opérations, puis une à une.
        store.update(&vec![wrap.as_str(); 100].join(" ;\n")).unwrap();
        for _ in 0..20 {
            store.update(&wrap).unwrap();
        }
        // La limite atteinte, `TRIPLE` échoue : ?u reste libre, le triplet est retiré
        // sans être remplacé. Quoi qu'il reste, le contenu s'exporte et se relit.
        assert_eq!(store.len(), 0);
        let mut dump = Vec::new();
        store.dump(&mut dump, RdfFormat::NTriples, None).unwrap();
        let copy = Store::new();
        copy.load_read(dump.as_slice(), RdfFormat::NTriples, &Default::default()).unwrap();
        assert_eq!(copy.len(), store.len());

        // À la limite, le terme est conservé ; il s'exporte et se relit dans chaque
        // syntaxe.
        let limit = 64;
        let store = Store::new();
        store.update(&format!("{PREFIX} INSERT DATA {{ :x :v 0 }}")).unwrap();
        store.update(&vec![wrap.as_str(); limit].join(" ;\n")).unwrap();
        assert_eq!(store.len(), 1);
        assert_eq!(rows(&store, "SELECT ?o WHERE { ?s ?p ?o FILTER(isTRIPLE(?o)) }"), Ok(1));
        let mut copy = store;
        for format in [RdfFormat::NTriples, RdfFormat::Turtle, RdfFormat::NQuads, RdfFormat::TriG] {
            let mut dump = Vec::new();
            copy.dump(&mut dump, format, None).unwrap();
            assert_eq!(String::from_utf8_lossy(&dump).matches("<<(").count(), limit, "{format:?}");
            copy = Store::new();
            copy.load_read(dump.as_slice(), format, &Default::default()).unwrap();
            assert_eq!(copy.len(), 1, "{format:?}");
        }
        // Le même terme, écrit dans une requête ou construit par programme.
        let term = nest("<<( :a :p ", "0", " )>>", limit);
        assert_eq!(rows(&copy, &format!("{PREFIX} SELECT * WHERE {{ :x :v {term} }}")), Ok(1));
        let other = Store::new();
        other.update(&format!("{PREFIX} INSERT DATA {{ :x :v {term} }}")).unwrap();
        assert_eq!(other.len(), 1);
        let deeper = nest("<<( :a :p ", "0", " )>>", limit + 1);
        assert!(matches!(other.update(&format!("{PREFIX} INSERT DATA {{ :x :w {deeper} }}")), Err(Error::Syntax(_))));
        let mut object = rusted_store::Term::Literal(rusted_store::Literal::new_simple("0"));
        let node = |local: &str| rusted_store::NamedNode::new(format!("http://e/{local}")).unwrap();
        for depth in 1..=limit + 1 {
            object = rusted_store::Term::Triple(Box::new(rusted_store::Triple {
                subject: node("a").into(),
                predicate: node("p"),
                object,
            }));
            let quad = rusted_store::Quad {
                subject: node("y").into(),
                predicate: node("v"),
                object: object.clone(),
                graph_name: rusted_store::GraphName::DefaultGraph,
            };
            assert_eq!(other.insert(&quad).is_ok(), depth <= limit, "profondeur {depth}");
        }
        assert_eq!(other.len(), 1 + limit);
    });
}

#[test]
fn pathological_regular_expressions_terminate() {
    on_small_stack(|| {
        let store = store();
        let regex = |pattern: &str| {
            let started = Instant::now();
            let found = rows(&store, &format!("{PREFIX} SELECT * WHERE {{ ?s :s ?o FILTER REGEX(?o, \"{pattern}\") }}"));
            assert!(started.elapsed() < Duration::from_secs(5), "{pattern} : {:?}", started.elapsed());
            found
        };
        // Retours arrière catastrophiques pour un moteur à retour arrière.
        assert_eq!(regex("^(a+)+$"), Ok(0));
        assert_eq!(regex("^(a|aa)+$"), Ok(0));
        assert_eq!(regex("^(a*)*b"), Ok(0));
        assert_eq!(regex("(a*)*c$"), Ok(1));
        // Imbrication : admise jusqu'à 64 groupes, erreur d'expression au-delà (le
        // filtre écarte alors la solution).
        assert_eq!(regex(&nest("(", "a", ")", 60)), Ok(1));
        assert_eq!(regex(&nest("(", "a", ")", 100_000)), Ok(0));
        // Répétitions démesurées : le motif est refusé sans être développé.
        assert_eq!(regex("(a{1,1000}){1,1000}"), Ok(0));
        assert_eq!(regex("(?:(?:(?:(?:){1000}){1000}){1000}){1000}"), Ok(0));
        // Un seul quantificateur par atome (grammaire XML Schema).
        assert_eq!(regex("a**"), Ok(0));
        assert_eq!(regex("a+?c"), Ok(1));
        let replace = format!("{PREFIX} SELECT (REPLACE(\"{}\", \"(a*)*\", \"x\") AS ?x) WHERE {{}}", "a".repeat(100_000));
        assert_eq!(rows(&store, &replace), Ok(1));
    });
}

/// L'échéance vaut aussi pour les requêtes qui ne lisent pas le magasin et pour les
/// fonctions dont le coût dépend de la taille de leurs opérandes.
#[test]
fn the_deadline_applies_everywhere() {
    on_small_stack(|| {
        let store = Store::with_options(StoreOptions { timeout: Some(Duration::from_millis(300)), ..Default::default() });
        store.update(&format!("{PREFIX} INSERT DATA {{ :a :p :b . :b :p :c . :c :p :a }}")).unwrap();
        let block = chain(|i| i.to_string(), " ", 3000);
        let text = "ab".repeat(100_000);
        let heavy = "(a|b|ab|ba|aba|bab){1,900}c";
        let cases = [
            ("produit de VALUES", format!("SELECT (COUNT(*) AS ?n) WHERE {{ VALUES ?a {{ {block} }} VALUES ?b {{ {block} }} VALUES ?c {{ {block} }} }}")),
            (
                "produit de sous-requêtes",
                format!("SELECT (COUNT(*) AS ?n) WHERE {{ {{ SELECT ?a WHERE {{ VALUES ?a {{ {block} }} }} }} {{ SELECT ?b WHERE {{ VALUES ?b {{ {block} }} }} }} {{ SELECT ?c WHERE {{ VALUES ?c {{ {block} }} }} }} }}"),
            ),
            (
                "tri d'un produit",
                format!("SELECT ?a ?b WHERE {{ VALUES ?a {{ {block} }} VALUES ?b {{ {block} }} VALUES ?c {{ {block} }} }} ORDER BY DESC(?a) ?b LIMIT 3"),
            ),
            ("REPLACE", format!("SELECT (STRLEN(REPLACE(\"{text}\", \"{heavy}\", \"x\")) AS ?x) WHERE {{}}")),
            ("REGEX", format!("SELECT ?x WHERE {{ BIND(\"{text}\" AS ?t) FILTER REGEX(?t, \"{heavy}\") BIND(1 AS ?x) }}")),
            (
                "chemins",
                format!("{PREFIX} SELECT (COUNT(*) AS ?n) WHERE {{ {} }}", chain(|i| format!("?a{i} :p* ?b{i} ."), " ", 12)),
            ),
        ];
        for (name, query) in cases {
            let started = Instant::now();
            match store.query(&query) {
                Err(Error::Evaluation(EvalError::Timeout)) => {}
                other => panic!("{name} : {:?} en {:?}", other.map(|_| ()), started.elapsed()),
            }
            assert!(started.elapsed() < Duration::from_secs(5), "{name} : arrêt en {:?}", started.elapsed());
        }
        // Une mise à jour interrompue n'a rien modifié.
        let update = format!("{PREFIX} INSERT {{ ?a :q ?b }} WHERE {{ VALUES ?a {{ {block} }} VALUES ?b {{ {block} }} VALUES ?c {{ {block} }} }}");
        assert!(matches!(store.update(&update), Err(Error::Evaluation(EvalError::Timeout))));
        assert_eq!(store.len(), 3);
        // Le tri d'une tranche initiale ne retient que la tranche.
        let store = Store::new();
        let block = chain(|i| i.to_string(), " ", 1500);
        let top = format!("SELECT ?a ?b WHERE {{ VALUES ?a {{ {block} }} VALUES ?b {{ {block} }} }} ORDER BY DESC(?a) ?b LIMIT 3 OFFSET 1");
        match store.query(&top).unwrap() {
            QueryResults::Solutions { rows, .. } => {
                let values: Vec<String> = rows
                    .iter()
                    .map(|row| row.iter().map(|t| t.as_ref().unwrap().to_string().split('"').nth(1).unwrap().to_owned()).collect::<Vec<_>>().join(","))
                    .collect();
                assert_eq!(values, ["1499,1", "1499,2", "1499,3"]);
            }
            _ => unreachable!(),
        }
    });
}
