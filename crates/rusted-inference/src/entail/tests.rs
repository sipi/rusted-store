use super::*;
use crate::datatype::Datatype;
use crate::testing::turtle;

fn verdict(regime: Regime, recognized: &[Datatype], premises: &str, conclusion: &str) -> Verdict {
    entails(&turtle(premises), &turtle(conclusion), regime, &Recognized::of(recognized))
}

#[track_caller]
fn entailed(regime: Regime, premises: &str, conclusion: &str) {
    assert_eq!(verdict(regime, &[], premises, conclusion), Verdict::Entailed, "{premises} ⊨ {conclusion}");
}

#[track_caller]
fn not_entailed(regime: Regime, premises: &str, conclusion: &str) {
    assert_eq!(verdict(regime, &[], premises, conclusion), Verdict::NotEntailed, "{premises} ⊭ {conclusion}");
}

#[track_caller]
fn inconsistent(regime: Regime, recognized: &[Datatype], premises: &str) {
    let verdict = verdict(regime, recognized, premises, "");
    assert!(matches!(verdict, Verdict::Inconsistent(_)), "{premises} : {verdict:?}");
}

#[test]
fn simple_entailment_is_instance_finding() {
    let graph = "ex:a ex:p ex:b . ex:b ex:p ex:c . ex:c ex:q \"x\" .";
    entailed(Regime::Simple, graph, "");
    entailed(Regime::Simple, graph, "ex:a ex:p ex:b .");
    entailed(Regime::Simple, graph, "ex:a ex:p _:x . _:x ex:p _:y . _:y ex:q \"x\" .");
    entailed(Regime::Simple, graph, "_:x ex:p _:y . _:z ex:p _:w .");
    not_entailed(Regime::Simple, graph, "ex:a ex:p ex:c .");
    not_entailed(Regime::Simple, graph, "_:x ex:p _:x .");
    not_entailed(Regime::Simple, graph, "ex:a ex:p _:x . _:x ex:q \"x\" .");
    // Un même nœud anonyme ne peut pas tenir lieu de deux termes.
    not_entailed(Regime::Simple, "ex:a ex:p ex:b . ex:c ex:q ex:d .", "ex:a ex:p _:x . ex:c ex:q _:x .");
    // Le régime simple ne connaît aucun axiome.
    not_entailed(Regime::Simple, graph, "ex:p rdf:type rdf:Property .");
    not_entailed(Regime::Simple, "", "rdf:type rdf:type rdf:Property .");
    // Les nœuds anonymes des prémisses sont des constantes propres aux prémisses.
    entailed(Regime::Simple, "_:a ex:p _:b .", "_:b ex:p _:a .");
    not_entailed(Regime::Simple, "_:a ex:p _:b .", "_:x ex:p _:x .");
}

#[test]
fn triple_terms_are_transparent_and_not_asserted() {
    let graph = "ex:a ex:says <<( ex:s ex:p ex:o )>> .";
    entailed(Regime::Simple, graph, "ex:a ex:says <<( _:x ex:p ex:o )>> .");
    entailed(Regime::Simple, graph, "_:a ex:says <<( _:x ex:p _:y )>> .");
    not_entailed(Regime::Simple, graph, "ex:a ex:says <<( _:x ex:p _:x )>> .");
    not_entailed(Regime::Simple, graph, "ex:s ex:p ex:o .");
    not_entailed(Regime::Simple, graph, "ex:a ex:says <<( ex:s ex:p ex:other )>> .");
    // L'inconnue d'un terme-triplet est la même que celle du reste du graphe.
    let linked = "ex:a ex:says <<( ex:s ex:p ex:o )>> . ex:s ex:q ex:t . ex:u ex:q ex:t .";
    entailed(Regime::Simple, linked, "ex:a ex:says <<( _:x ex:p ex:o )>> . _:x ex:q ex:t .");
    not_entailed(Regime::Simple, linked, "ex:a ex:says <<( _:x ex:p ex:o )>> . _:x ex:q ex:other .");
    // Imbrication.
    let nested = "ex:a ex:says <<( ex:s ex:p <<( ex:s2 ex:p2 ex:o2 )>> )>> .";
    entailed(Regime::Simple, nested, "ex:a ex:says <<( ex:s ex:p <<( _:x ex:p2 _:y )>> )>> .");
    entailed(Regime::Simple, nested, "ex:a ex:says <<( ex:s ex:p _:t )>> .");
    not_entailed(Regime::Simple, nested, "ex:a ex:says <<( ex:s ex:p <<( _:x ex:p2 _:x )>> )>> .");
}

#[test]
fn rdf_entailment() {
    let graph = "ex:a ex:p ex:b .";
    entailed(Regime::Rdf, graph, "ex:p rdf:type rdf:Property .");
    not_entailed(Regime::Rdf, graph, "ex:a rdf:type rdf:Property .");
    entailed(Regime::Rdf, "", "rdf:type rdf:type rdf:Property . rdf:nil rdf:type rdf:List .");
    entailed(Regime::Rdf, "", "rdf:_1 rdf:type rdf:Property .");
    entailed(Regime::Rdf, "", "rdf:_27 rdf:type rdf:Property . rdf:_1234567890123456789012345 rdf:type rdf:Property .");
    not_entailed(Regime::Rdf, "", "rdf:_0 rdf:type rdf:Property .");
    not_entailed(Regime::Rdf, "", "rdf:Alt rdf:type rdf:Property .");
    // RDF ne connaît pas RDFS.
    not_entailed(Regime::Rdf, graph, "ex:a rdf:type rdfs:Resource .");
    not_entailed(Regime::Rdf, "ex:a rdf:type ex:C . ex:C rdfs:subClassOf ex:D .", "ex:a rdf:type ex:D .");
    // rdfD1 : deux occurrences d'une même chaîne sont une même chose, de type xsd:string.
    let strings = "ex:a ex:p \"string\" . ex:b ex:q \"string\"^^xsd:string .";
    entailed(Regime::Rdf, strings, "ex:a ex:p _:b . ex:b ex:q _:b . _:b rdf:type xsd:string .");
    not_entailed(Regime::Rdf, "ex:a ex:p \"un\" . ex:b ex:q \"deux\" .", "ex:a ex:p _:b . ex:b ex:q _:b .");
    not_entailed(Regime::Rdf, strings, "ex:a ex:p _:b . _:b rdf:type rdf:langString .");
    entailed(Regime::Rdf, "ex:a ex:p \"chat\"@fr .", "ex:a ex:p _:b . _:b rdf:type rdf:langString .");
    entailed(Regime::Rdf, "ex:a ex:p \"chat\"@fr--ltr .", "ex:a ex:p _:b . _:b rdf:type rdf:dirLangString .");
    // rdfD1a : chaque type reconnu a une valeur.
    entailed(Regime::Rdf, "", "_:x rdf:type xsd:string . _:y rdf:type rdf:langString . _:z rdf:type rdf:dirLangString .");
    not_entailed(Regime::Rdf, "", "_:x rdf:type xsd:integer .");
    assert_eq!(verdict(Regime::Rdf, &[Datatype::Integer], "", "_:x rdf:type xsd:integer ."), Verdict::Entailed);
    // Un littéral du graphe conclu, bien formé, est de son type même si les prémisses l'ignorent.
    assert_eq!(
        verdict(Regime::Rdf, &[Datatype::Integer], "ex:a ex:p \"42\"^^xsd:integer .", "ex:a ex:p _:x . _:x rdf:type xsd:integer ."),
        Verdict::Entailed
    );
    not_entailed(Regime::Rdf, "ex:a ex:p \"42\"^^xsd:integer .", "ex:a ex:p _:x . _:x rdf:type xsd:integer .");
    // Le prédicat d'un terme-triplet est une propriété.
    entailed(Regime::Rdf, "ex:a ex:says <<( ex:s ex:p <<( ex:s2 ex:p2 ex:o2 )>> )>> .", "ex:p rdf:type rdf:Property . ex:p2 rdf:type rdf:Property .");
    not_entailed(Regime::Rdf, "ex:a ex:says <<( ex:s ex:p ex:o )>> .", "ex:s rdf:type rdf:Property .");
}

#[test]
fn rdfs_entailment_follows_the_specification_examples() {
    // RDF 1.2 Semantics, annexe A : trois exemples que les règles ordinaires manquent.
    entailed(
        Regime::Rdfs,
        "ex:a rdfs:subPropertyOf _:b . _:b rdfs:domain ex:c . ex:d ex:a ex:e .",
        "ex:d rdf:type ex:c .",
    );
    entailed(Regime::Rdfs, "ex:a ex:b ex:c . ex:x ex:y <<( ex:a ex:b ex:c )>> .", "ex:x ex:y _:t . _:t rdf:type rdfs:Proposition .");
    // § 9.2.1 : exemple de rdfs14.
    entailed(
        Regime::Rdfs,
        "ex:a ex:b <<( ex:c ex:d <<( ex:e ex:f ex:g )>> )>> .",
        "ex:a ex:b <<( ex:c ex:d _:b1 )>> . ex:a ex:b _:b2 . _:b1 rdf:type rdfs:Proposition . _:b2 rdf:type rdfs:Proposition .",
    );
    entailed(Regime::Rdfs, "ex:a rdf:reifies ex:b .", "ex:b rdf:type rdfs:Proposition .");
    // SPARQL 1.1 Entailment Regimes, § 1.2.
    let books = "ex:book1 rdf:type ex:Publication . ex:book2 rdf:type ex:Article . ex:Article rdfs:subClassOf ex:Publication .
        ex:publishes rdfs:range ex:Publication . ex:MITPress ex:publishes ex:book3 .";
    entailed(Regime::Rdfs, books, "ex:book2 rdf:type ex:Publication . ex:book3 rdf:type ex:Publication .");
    not_entailed(Regime::Rdfs, books, "ex:MITPress rdf:type ex:Publication .");
    not_entailed(Regime::Rdfs, books, "ex:book1 rdf:type ex:Article .");
    // Hiérarchies.
    let schema = "ex:A rdfs:subClassOf ex:B . ex:B rdfs:subClassOf ex:C . ex:p rdfs:subPropertyOf ex:q .
        ex:q rdfs:subPropertyOf ex:r . ex:r rdfs:domain ex:A . ex:x ex:p ex:y .";
    entailed(Regime::Rdfs, schema, "ex:A rdfs:subClassOf ex:C . ex:p rdfs:subPropertyOf ex:r . ex:x ex:r ex:y . ex:x rdf:type ex:C .");
    entailed(Regime::Rdfs, schema, "ex:A rdfs:subClassOf ex:A . ex:p rdfs:subPropertyOf ex:p . ex:C rdf:type rdfs:Class .");
    entailed(Regime::Rdfs, schema, "ex:A rdfs:subClassOf rdfs:Resource . ex:y rdf:type rdfs:Resource . ex:p rdf:type rdfs:Resource .");
    not_entailed(Regime::Rdfs, schema, "ex:y rdf:type ex:A .");
    not_entailed(Regime::Rdfs, schema, "ex:C rdfs:subClassOf ex:A .");
    // Les relations de schéma ne se déduisent pas des extensions (elles sont intensionnelles).
    not_entailed(Regime::Rdfs, "ex:a rdf:type ex:A . ex:a rdf:type ex:B .", "ex:A rdfs:subClassOf ex:B .");
    not_entailed(Regime::Rdfs, "ex:a ex:p ex:b . ex:a ex:q ex:b .", "ex:p rdfs:subPropertyOf ex:q .");
    not_entailed(Regime::Rdfs, "ex:a ex:p ex:b . ex:a rdf:type ex:A .", "ex:p rdfs:domain ex:A .");
    // Littéraux.
    entailed(Regime::Rdfs, "ex:a ex:p \"x\" .", "ex:a ex:p _:l . _:l rdf:type rdfs:Literal . _:l rdf:type xsd:string .");
    entailed(Regime::Rdfs, "ex:a rdfs:label \"x\"^^ex:dt .", "ex:a rdfs:label _:l . _:l rdf:type rdfs:Literal .");
    not_entailed(Regime::Rdfs, "ex:a ex:p \"x\"^^ex:dt .", "ex:a ex:p _:l . _:l rdf:type rdfs:Literal .");
}

#[test]
fn rdfs_axioms_hold_for_terms_the_graph_does_not_mention() {
    entailed(Regime::Rdfs, "", "rdf:_1 rdf:type rdfs:ContainerMembershipProperty . rdf:_1 rdfs:subPropertyOf rdfs:member .");
    entailed(Regime::Rdfs, "", "rdf:_42 rdfs:subPropertyOf rdfs:member . rdf:_42 rdfs:domain rdfs:Resource .");
    entailed(Regime::Rdfs, "ex:a rdf:_3 ex:b .", "ex:a rdfs:member ex:b .");
    not_entailed(Regime::Rdfs, "ex:a rdfs:member ex:b .", "ex:a rdf:_1 ex:b .");
    not_entailed(Regime::Rdfs, "", "rdf:_1 rdfs:subPropertyOf rdf:_2 .");
    // Toute IRI désigne une ressource.
    entailed(Regime::Rdfs, "", "ex:jamaisVu rdf:type rdfs:Resource .");
    not_entailed(Regime::Rdfs, "", "ex:jamaisVu rdf:type rdfs:Class .");
    not_entailed(Regime::Rdfs, "", "ex:un ex:jamaisVu ex:deux .");
    entailed(Regime::Rdfs, "", "xsd:string rdf:type rdfs:Datatype . rdf:langString rdfs:subClassOf rdfs:Literal .");
    not_entailed(Regime::Rdfs, "", "xsd:integer rdf:type rdfs:Datatype .");
    assert_eq!(verdict(Regime::Rdfs, &[Datatype::Integer], "", "xsd:integer rdf:type rdfs:Datatype ."), Verdict::Entailed);
    entailed(Regime::Rdfs, "", "_:p rdf:type rdfs:Proposition . rdfs:Proposition rdfs:subClassOf rdfs:Resource .");
    // Si tout ce qui a un type est en relation ex:q avec ce type, les classes dont un
    // membre existe dans toute interprétation sont dans le co-domaine de ex:q — même
    // quand aucun de leurs membres n'est nommé.
    let everything = "rdf:type rdfs:subPropertyOf ex:q . ex:q rdfs:range ex:R .";
    entailed(Regime::Rdfs, everything, "rdfs:ContainerMembershipProperty rdf:type ex:R .");
    entailed(Regime::Rdfs, everything, "xsd:string rdf:type ex:R . rdf:langString rdf:type ex:R . rdf:dirLangString rdf:type ex:R .");
    entailed(Regime::Rdfs, everything, "rdfs:Proposition rdf:type ex:R . rdfs:Resource rdf:type ex:R . rdf:List rdf:type ex:R .");
    not_entailed(Regime::Rdfs, everything, "rdf:Statement rdf:type ex:R .");
    not_entailed(Regime::Rdfs, everything, "rdfs:Container rdf:type ex:R .");
    // Un littéral ou un terme-triplet que seule la conclusion nomme désigne lui aussi une
    // ressource : si toute ressource est une classe, il est sous-classe de lui-même.
    let classes = "rdfs:Resource rdfs:subClassOf rdfs:Class . ex:u ex:b ex:v .";
    entailed(Regime::Rdfs, classes, "_:x rdfs:subClassOf \"zzz\" .");
    entailed(Regime::Rdfs, classes, "_:x rdfs:subClassOf \"zzz\"@fr .");
    not_entailed(Regime::Rdfs, classes, "_:x rdfs:subClassOf \"zzz\"^^ex:dt .");
    not_entailed(Regime::Rdfs, classes, "ex:autre rdfs:subClassOf \"zzz\" .");
    not_entailed(Regime::Rdfs, "ex:u ex:b ex:v .", "_:x rdfs:subClassOf \"zzz\" .");
    entailed(Regime::Rdfs, classes, "_:x rdfs:subClassOf <<( ex:a ex:b ex:c )>> .");
    entailed(Regime::Rdfs, classes, "_:x rdfs:subClassOf <<( ex:a ex:b <<( ex:d ex:b \"e\" )>> )>> .");
    // … à condition de dénoter : son prédicat doit être une propriété.
    not_entailed(Regime::Rdfs, classes, "_:x rdfs:subClassOf <<( ex:a ex:inconnue ex:c )>> .");
    not_entailed(Regime::Rdfs, classes, "_:x rdfs:subClassOf <<( ex:a ex:b <<( ex:d ex:inconnue ex:e )>> )>> .");
    not_entailed(Regime::Rdfs, classes, "_:x rdfs:subClassOf <<( ex:a ex:b \"e\"^^ex:dt )>> .");
    not_entailed(Regime::Rdfs, "rdfs:Resource rdfs:subClassOf rdfs:Class .", "_:x rdfs:subClassOf <<( ex:a ex:b ex:c )>> .");
    // Une IRI jamais vue hérite de ce que le graphe dit de toute ressource.
    let all = "rdfs:Resource rdfs:subClassOf ex:Tout . rdf:type rdfs:subPropertyOf ex:q .";
    entailed(Regime::Rdfs, all, "ex:jamaisVu rdf:type ex:Tout . ex:jamaisVu ex:q rdfs:Resource .");
    entailed(Regime::Rdfs, all, "rdf:_9 rdf:type ex:Tout . rdf:_9 ex:q rdfs:ContainerMembershipProperty .");
    not_entailed(Regime::Rdfs, all, "ex:jamaisVu ex:q rdfs:Class .");
    not_entailed(Regime::Rdfs, all, "ex:un ex:q ex:deux .");
}

#[test]
fn inconsistent_graphs_entail_everything() {
    // Littéral mal formé d'un type reconnu.
    inconsistent(Regime::Rdf, &[Datatype::Integer], "ex:a ex:p \"flargh\"^^xsd:integer .");
    inconsistent(Regime::Simple, &[Datatype::Integer], "ex:a ex:p \"flargh\"^^xsd:integer .");
    inconsistent(Regime::Rdfs, &[Datatype::Int], "ex:a ex:p \" 3 \"^^xsd:int .");
    inconsistent(Regime::Rdfs, &[], "ex:a ex:p \"nul\\u0000\" .");
    inconsistent(Regime::Rdfs, &[Datatype::Integer], "ex:a ex:says <<( ex:s ex:p \"x\"^^xsd:integer )>> .");
    // Le même littéral, type non reconnu : un nom opaque.
    not_entailed(Regime::Rdfs, "ex:a ex:p \"flargh\"^^xsd:integer .", "ex:b ex:p ex:c .");
    // Conflits de co-domaine.
    inconsistent(Regime::Rdfs, &[Datatype::Integer], "ex:p rdfs:range xsd:string . ex:a ex:p \"25\"^^xsd:integer .");
    inconsistent(Regime::Rdfs, &[Datatype::Integer], "ex:p rdfs:range xsd:integer . ex:a ex:p \"a\" .");
    inconsistent(Regime::Rdfs, &[], "ex:p rdfs:range rdf:langString . ex:a ex:p \"a\" .");
    inconsistent(Regime::Rdfs, &[], "ex:p rdfs:range xsd:string . ex:a ex:p \"a\"@en .");
    assert_eq!(
        verdict(Regime::Rdfs, &[], "ex:p rdfs:range xsd:string . ex:a ex:p \"a\" .", "ex:b ex:p ex:c ."),
        Verdict::NotEntailed
    );
    // Types disjoints (RDF 1.2 Semantics, § 8 et § 9).
    inconsistent(Regime::Rdf, &[Datatype::Integer, Datatype::Boolean], "_:x rdf:type xsd:boolean . _:x rdf:type xsd:integer .");
    inconsistent(
        Regime::Rdfs,
        &[Datatype::Integer, Datatype::Boolean],
        "ex:p rdfs:domain xsd:boolean . ex:a rdf:type xsd:integer . ex:a ex:p ex:c .",
    );
    // Contradictions de schéma, révélées par les témoins.
    inconsistent(Regime::Rdfs, &[], "xsd:string rdfs:subClassOf rdf:langString .");
    inconsistent(Regime::Rdfs, &[], "rdfs:Resource rdfs:subClassOf xsd:string .");
    inconsistent(Regime::Rdfs, &[], "rdf:type rdfs:range xsd:string .");
    // Ce qui n'est pas contradictoire.
    let consistent = |recognized: &[Datatype], premises: &str| {
        assert_eq!(verdict(Regime::Rdfs, recognized, premises, "ex:n ex:n ex:n ."), Verdict::NotEntailed, "{premises}");
    };
    consistent(&[Datatype::Integer, Datatype::Decimal], "xsd:integer rdfs:subClassOf xsd:decimal .");
    consistent(&[Datatype::Integer, Datatype::Decimal], "ex:p rdfs:range xsd:decimal . ex:a ex:p \"3\"^^xsd:integer .");
    consistent(&[], "ex:a rdf:type xsd:string . ex:a rdf:type rdfs:Literal .");
    consistent(&[], "ex:a rdf:type rdfs:Literal . ex:C rdfs:subClassOf rdfs:Literal .");
    // Un graphe incohérent entraîne tout, et le dit.
    let verdict = verdict(Regime::Rdfs, &[], "ex:p rdfs:range rdf:langString . ex:a ex:p \"a\" .", "ex:n ex:n ex:n .");
    let Verdict::Inconsistent(message) = verdict else { panic!("{verdict:?}") };
    assert!(message.contains("\"a\"") && message.contains("langString"), "{message}");
    // Un littéral mal formé dans la conclusion la rend insatisfiable, sans rien dire des prémisses.
    assert_eq!(
        self::verdict(Regime::Rdf, &[Datatype::Integer], "ex:a ex:p ex:b .", "ex:a ex:p \"x\"^^xsd:integer ."),
        Verdict::NotEntailed
    );
}

#[test]
fn recognized_datatypes_identify_values() {
    let numbers = [Datatype::Integer, Datatype::Decimal, Datatype::Int, Datatype::Double, Datatype::Float];
    let check = |regime: Regime, premises: &str, conclusion: &str, expected: bool| {
        let expected = if expected { Verdict::Entailed } else { Verdict::NotEntailed };
        assert_eq!(verdict(regime, &numbers, premises, conclusion), expected, "{premises} / {conclusion}");
    };
    for regime in [Regime::Simple, Regime::Rdf, Regime::Rdfs] {
        check(regime, "ex:a ex:p \"010\"^^xsd:integer .", "ex:a ex:p \"10\"^^xsd:integer .", true);
        check(regime, "ex:a ex:p \"10\"^^xsd:integer .", "ex:a ex:p \"10.0\"^^xsd:decimal .", true);
        check(regime, "ex:a ex:p \"10\"^^xsd:int .", "ex:a ex:p \"10\"^^xsd:integer .", true);
        check(regime, "ex:a ex:p \"10\"^^xsd:integer .", "ex:a ex:p \"11\"^^xsd:integer .", false);
        check(regime, "ex:a ex:p \"1E400\"^^xsd:double .", "ex:a ex:p \"1E401\"^^xsd:double .", true);
        check(regime, "ex:a ex:p \"0\"^^xsd:double .", "ex:a ex:p \"-0\"^^xsd:double .", false);
        check(regime, "ex:a ex:p \"1\"^^xsd:double .", "ex:a ex:p \"1\"^^xsd:float .", false);
        check(regime, "ex:a ex:p \"1\"^^xsd:double .", "ex:a ex:p \"1\"^^xsd:decimal .", false);
        check(regime, "ex:a ex:says <<( ex:s ex:p \"042\"^^xsd:integer )>> .", "ex:a ex:says <<( ex:s ex:p \"42\"^^xsd:integer )>> .", true);
        // Type non reconnu : les formes lexicales distinctes restent distinctes.
        check(regime, "ex:a ex:p \"1\"^^xsd:boolean .", "ex:a ex:p \"true\"^^xsd:boolean .", false);
    }
    // Une valeur est de tous les types reconnus qui la contiennent.
    check(Regime::Rdf, "ex:a ex:p \"10\"^^xsd:int .", "ex:a ex:p _:x . _:x rdf:type xsd:decimal . _:x rdf:type xsd:integer .", true);
    check(Regime::Rdf, "ex:a ex:p \"10.5\"^^xsd:decimal .", "ex:a ex:p _:x . _:x rdf:type xsd:integer .", false);
    check(Regime::Rdf, "ex:a ex:p \"10\"^^xsd:int .", "ex:a ex:p _:x . _:x rdf:type xsd:double .", false);
    // Un terme rangé dans un type l'est dans les types qui le contiennent.
    check(Regime::Rdfs, "ex:p rdfs:range xsd:int . ex:a ex:p ex:b .", "ex:b rdf:type xsd:integer . ex:b rdf:type xsd:decimal .", true);
    check(Regime::Rdfs, "ex:p rdfs:range xsd:integer . ex:a ex:p ex:b .", "ex:b rdf:type xsd:int .", false);
    // … sous RDF aussi, où seul un typage explicite range un terme dans un type.
    check(Regime::Rdf, "ex:b rdf:type xsd:int .", "ex:b rdf:type xsd:integer . ex:b rdf:type xsd:decimal .", true);
    check(Regime::Rdf, "ex:b rdf:type xsd:integer .", "ex:b rdf:type xsd:int .", false);
    check(Regime::Rdf, "ex:b rdfs:subClassOf xsd:int .", "ex:b rdf:type xsd:integer .", false);
    // L'inclusion des espaces de valeurs n'est pas une relation de sous-classe.
    check(Regime::Rdfs, "", "xsd:int rdfs:subClassOf xsd:integer .", false);
}

#[test]
fn rho_df_follows_its_own_table() {
    let graph = "ex:A rdfs:subClassOf ex:B . ex:p rdfs:subPropertyOf ex:q . ex:q rdfs:domain ex:A . ex:q rdfs:range ex:D .
        ex:x ex:p ex:y .";
    entailed(Regime::RhoDf, graph, "ex:x ex:q ex:y . ex:x rdf:type ex:A . ex:x rdf:type ex:B . ex:y rdf:type ex:D .");
    entailed(Regime::RhoDf, graph, "ex:p rdfs:subPropertyOf ex:p . ex:q rdfs:subPropertyOf ex:q . ex:A rdfs:subClassOf ex:A .");
    entailed(Regime::RhoDf, graph, "ex:D rdfs:subClassOf ex:D . ex:B rdfs:subClassOf ex:B .");
    entailed(Regime::RhoDf, "", "rdf:type rdfs:subPropertyOf rdf:type . rdfs:domain rdfs:subPropertyOf rdfs:domain .");
    // Pas d'axiomes : rien sur rdfs:Resource, rdf:Property, les conteneurs, les types de données.
    not_entailed(Regime::RhoDf, graph, "ex:x rdf:type rdfs:Resource .");
    not_entailed(Regime::RhoDf, graph, "ex:p rdf:type rdf:Property .");
    not_entailed(Regime::RhoDf, "", "rdf:_1 rdfs:subPropertyOf rdfs:member .");
    not_entailed(Regime::RhoDf, "ex:a ex:p \"x\" .", "ex:a ex:p _:l . _:l rdf:type xsd:string .");
    // Règles 5 : typage à travers une sur-propriété anonyme.
    entailed(Regime::RhoDf, "ex:a rdfs:subPropertyOf _:b . _:b rdfs:domain ex:c . ex:d ex:a ex:e .", "ex:d rdf:type ex:c .");
    entailed(Regime::RhoDf, "ex:a rdfs:subPropertyOf _:b . _:b rdfs:range ex:c . ex:d ex:a ex:e .", "ex:e rdf:type ex:c .");
    // Là où ρdf et RDFS divergent : un mot de ρdf en position de sujet.
    let own = "rdf:type rdfs:domain ex:X .";
    not_entailed(Regime::RhoDf, own, "rdf:type rdf:type ex:X .");
    entailed(Regime::Rdfs, own, "rdf:type rdf:type ex:X .");
    let lifted = "rdf:type rdfs:subPropertyOf ex:q . ex:q rdfs:domain ex:X . ex:a ex:p ex:b .";
    not_entailed(Regime::RhoDf, lifted, "ex:a rdf:type ex:X .");
    entailed(Regime::Rdfs, lifted, "ex:a rdf:type ex:X .");
    // Un triplet de ρdf a une IRI pour prédicat : une sur-propriété anonyme ou littérale
    // ne devient jamais prédicat.
    for graph in ["ex:a rdfs:subPropertyOf _:b . ex:d ex:a ex:e .", "ex:a rdfs:subPropertyOf \"x\" . ex:d ex:a ex:e ."] {
        let closure = GraphClosure::new(&turtle(graph), Regime::RhoDf, &Recognized::none());
        assert!(closure.triples().all(|[_, p, _]| closure.table.kind(p) == crate::Kind::Iri), "{graph}");
    }
    // ρdf n'a pas de contradiction.
    not_entailed(Regime::RhoDf, "ex:p rdfs:range rdf:langString . ex:a ex:p \"a\" .", "ex:n ex:n ex:n .");
}

#[test]
fn closures_expose_visible_triples() {
    let closure = GraphClosure::new(&turtle("ex:a ex:p \"x\" ."), Regime::Rdfs, &Recognized::none());
    assert!(closure.contradiction.is_none());
    let visible = closure.visible();
    let text: Vec<String> = visible.iter().map(|triple| triple.to_string()).collect();
    let has = |needle: &str| text.iter().any(|line| line.contains(needle));
    assert!(has("<http://example.org/a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2000/01/rdf-schema#Resource>"));
    assert!(has("<http://example.org/p> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/1999/02/22-rdf-syntax-ns#Property>"));
    // Ni littéral en sujet, ni témoin.
    assert!(text.iter().all(|line| !line.starts_with('"') && !line.contains("temoin")));
    assert!(visible.len() < closure.len());
    assert!(closure.triples().any(|triple| closure.mentions_witness(&triple)));
    assert_eq!(closure.stats.added + closure.theory.seed.len(), closure.derived.len());
    // Tous les termes de la fermeture viennent du graphe, du vocabulaire ou des témoins.
    let terms = terms_of(&closure.table, &closure.sources());
    assert!(terms.len() <= closure.table.len());
}
