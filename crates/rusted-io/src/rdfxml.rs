//! RDF/XML 1.2 (lecture).
//!
//! L'analyseur parcourt l'arbre produit par [`crate::xml`] en suivant la grammaire de
//! « RDF 1.2 XML Syntax » : éléments de nœud, éléments de propriété (ressource,
//! littéral, vide, `rdf:parseType` `Resource` / `Collection` / `Literal` / `Triple`),
//! attributs de propriété, réification par `rdf:ID`, annotations `rdf:annotation` et
//! `rdf:annotationNodeID`, direction de base `its:dir`.

use crate::SyntaxError;
use crate::xml::{self, Element, Node, XML_NS};
use rusted_model::iri::IriBase;
use rusted_model::vocab::rdf;
use rusted_model::{BlankNode, Direction, Literal, NamedNode, Quad, Subject, Term, Triple};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const ITS_NS: &str = "http://www.w3.org/2005/11/its";
/// Imbrication maximale des éléments. Un terme-triplet (`rdf:parseType="Triple"`)
/// occupe deux niveaux : la borne admet des termes-triplets de l'imbrication maximale
/// ([`rusted_model::MAX_TRIPLE_TERM_DEPTH`]) et guère plus.
const MAX_DEPTH: usize = 2 * rusted_model::MAX_TRIPLE_TERM_DEPTH + 8;

type PResult<T> = Result<T, SyntaxError>;

/// Contexte hérité d'élément en élément.
#[derive(Clone)]
struct Context {
    base: Option<Rc<IriBase>>,
    language: Option<Rc<str>>,
    direction: Option<Direction>,
    /// Vrai si une version RDF ≥ 1.2 est annoncée par `rdf:version`.
    rdf12: bool,
}

struct Parser<'f> {
    sink: &'f mut dyn FnMut(Quad),
    /// IRI déjà produites par `rdf:ID` (elles doivent être uniques dans le document).
    ids: HashSet<String>,
    blank_nodes: HashMap<String, BlankNode>,
    /// Triplets collectés à l'intérieur de `rdf:parseType="Triple"`.
    collectors: Vec<Vec<Triple>>,
    depth: usize,
}

/// Analyse un document RDF/XML.
pub fn parse_str(
    input: &str,
    base_iri: Option<&str>,
    sink: &mut dyn FnMut(Quad),
) -> Result<(), SyntaxError> {
    interpret(xml::parse(input)?, base_iri, sink)
}

/// Analyse un document RDF/XML dont l'arbre XML ne doit pas dépasser `max_tree_bytes`
/// octets (estimés).
pub fn parse_str_within(
    input: &str,
    base_iri: Option<&str>,
    max_tree_bytes: usize,
    sink: &mut dyn FnMut(Quad),
) -> Result<(), crate::BoundedParseError> {
    let root = match xml::parse_bounded(input, max_tree_bytes, None) {
        Ok(root) => root,
        Err(xml::BoundedError::TooLarge) => return Err(crate::BoundedParseError::TooLarge),
        Err(xml::BoundedError::Syntax(error)) => return Err(crate::BoundedParseError::Syntax(error)),
    };
    interpret(root, base_iri, sink).map_err(crate::BoundedParseError::Syntax)
}

/// Interprète l'arbre XML d'un document RDF/XML.
fn interpret(root: Element, base_iri: Option<&str>, sink: &mut dyn FnMut(Quad)) -> Result<(), SyntaxError> {
    let base = match base_iri {
        Some(b) => Some(Rc::new(
            IriBase::parse(b)
                .map_err(|e| SyntaxError::new(1, 1, format!("IRI de base invalide : {e}")))?,
        )),
        None => None,
    };
    let mut parser = Parser {
        sink,
        ids: HashSet::new(),
        blank_nodes: HashMap::new(),
        collectors: Vec::new(),
        depth: 0,
    };
    let context = Context { base, language: None, direction: None, rdf12: false };
    if root.is(rdf::NS, "RDF") {
        let context = parser.context(&root, &context)?;
        for (iri, _) in attributes(&root)? {
            return error(&root, format!("attribut interdit sur rdf:RDF : {iri}"));
        }
        parser.node_elements(&root, &context).map(|_| ())
    } else {
        parser.node_element(&root, &context).map(|_| ())
    }
}

fn error<T>(e: &Element, message: impl Into<String>) -> PResult<T> {
    Err(SyntaxError::new(e.line, e.column, message))
}

fn is_xml_whitespace(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
}

fn starts_with_xml(s: &str) -> bool {
    s.len() >= 3 && s[..3].eq_ignore_ascii_case("xml")
}

fn rdf_local(iri: &str) -> Option<&str> {
    iri.strip_prefix(rdf::NS)
}

/// Attributs RDF d'un élément : (IRI, valeur). Les attributs `xml:*`, `its:dir`,
/// `its:version` et `rdf:version` sont traités par [`Parser::context`] et écartés ici.
fn attributes(e: &Element) -> PResult<Vec<(String, &str)>> {
    let mut out: Vec<(String, &str)> = Vec::with_capacity(e.attributes.len());
    for a in &e.attributes {
        if &*a.ns == XML_NS
            || starts_with_xml(&a.prefix)
            || (a.prefix.is_empty() && starts_with_xml(&a.local))
            || (&*a.ns == ITS_NS && matches!(a.local.as_str(), "dir" | "version"))
        {
            continue;
        }
        let iri = if a.ns.is_empty() {
            match a.local.as_str() {
                "ID" | "about" | "parseType" | "resource" | "type" => {
                    format!("{}{}", rdf::NS, a.local)
                }
                "version" => continue,
                other => return error(e, format!("attribut sans espace de noms : {other}")),
            }
        } else if &*a.ns == rdf::NS && a.local == "version" {
            continue;
        } else {
            format!("{}{}", a.ns, a.local)
        };
        out.push((iri, a.value.as_str()));
    }
    // Deux attributs de même IRI (deux préfixes liés au même espace de noms) : la
    // recherche se fait sur les IRI triées, pour rester rapide sur une balise qui porte
    // des dizaines de milliers d'attributs.
    let mut sorted: Vec<&str> = out.iter().map(|(iri, _)| iri.as_str()).collect();
    sorted.sort_unstable();
    if let Some(pair) = sorted.windows(2).find(|pair| pair[0] == pair[1]) {
        return error(e, format!("attribut en double : {}", pair[0]));
    }
    Ok(out)
}

/// Vrai si la version annoncée active les fonctionnalités RDF 1.2.
fn enables_rdf12(version: &str) -> bool {
    let mut parts = version.split(['.', '-']);
    let major = parts.next().and_then(|p| p.parse::<u32>().ok());
    let minor = parts.next().and_then(|p| p.parse::<u32>().ok());
    match (major, minor) {
        (Some(major), Some(minor)) => (major, minor) >= (1, 2),
        (Some(major), None) => major >= 2,
        _ => false,
    }
}

fn check_property_attribute(e: &Element, iri: &str) -> PResult<()> {
    if let Some(
        local @ ("RDF" | "ID" | "about" | "parseType" | "resource" | "nodeID" | "datatype"
        | "Description" | "li" | "aboutEach" | "aboutEachPrefix" | "bagID" | "annotation"
        | "annotationNodeID"),
    ) = rdf_local(iri)
    {
        return error(e, format!("rdf:{local} ne peut pas être un attribut de propriété ici"));
    }
    Ok(())
}

impl Parser<'_> {
    fn emit(&mut self, subject: Subject, predicate: NamedNode, object: Term) {
        match self.collectors.last_mut() {
            Some(collector) => collector.push(Triple { subject, predicate, object }),
            None => (self.sink)(Quad {
                subject,
                predicate,
                object,
                graph_name: rusted_model::GraphName::DefaultGraph,
            }),
        }
    }

    /// Calcule le contexte d'un élément : base, langue, direction et version.
    fn context(&self, e: &Element, parent: &Context) -> PResult<Context> {
        let mut context = parent.clone();
        for a in &e.attributes {
            let is_version = a.local == "version" && (&*a.ns == rdf::NS || a.ns.is_empty());
            if is_version {
                context.rdf12 = enables_rdf12(&a.value);
            }
        }
        for a in &e.attributes {
            if &*a.ns == XML_NS && a.local == "base" {
                let resolved = match &context.base {
                    Some(base) => base.resolve(&a.value),
                    None => rusted_model::iri::resolve(None, &a.value),
                };
                let parsed = resolved.and_then(IriBase::parse);
                match parsed {
                    Ok(base) => context.base = Some(Rc::new(base)),
                    Err(err) => return error(e, format!("xml:base invalide : {err}")),
                }
            } else if &*a.ns == XML_NS && a.local == "lang" {
                if a.value.is_empty() {
                    context.language = None;
                } else if rusted_model::lang::is_well_formed(&a.value) {
                    context.language = Some(Rc::from(a.value.to_ascii_lowercase()));
                } else {
                    return error(e, format!("étiquette de langue mal formée : {:?}", a.value));
                }
            } else if &*a.ns == ITS_NS && a.local == "dir" && context.rdf12 {
                context.direction = match a.value.as_str() {
                    "" => None,
                    other => match Direction::parse(other) {
                        Some(d) => Some(d),
                        None => return error(e, format!("its:dir invalide : {other:?}")),
                    },
                };
            }
        }
        Ok(context)
    }

    fn resolve(&self, e: &Element, context: &Context, reference: &str) -> PResult<NamedNode> {
        let resolved = match &context.base {
            Some(base) => base.resolve(reference),
            None => rusted_model::iri::resolve(None, reference),
        };
        match resolved {
            Ok(iri) => Ok(NamedNode::new_unchecked(iri)),
            Err(err) => error(e, format!("IRI invalide {reference:?} : {err}")),
        }
    }

    /// IRI d'un `rdf:ID`, unique dans le document.
    fn id_iri(&mut self, e: &Element, context: &Context, id: &str) -> PResult<NamedNode> {
        if !xml::is_nc_name(id) {
            return error(e, format!("rdf:ID n'est pas un NCName : {id:?}"));
        }
        let iri = self.resolve(e, context, &format!("#{id}"))?;
        if !self.ids.insert(iri.as_str().to_owned()) {
            return error(e, format!("rdf:ID en double : {id:?}"));
        }
        Ok(iri)
    }

    fn blank_node(&mut self, e: &Element, node_id: &str) -> PResult<BlankNode> {
        if !xml::is_nc_name(node_id) {
            return error(e, format!("identifiant de nœud anonyme invalide : {node_id:?}"));
        }
        Ok(self.blank_nodes.entry(node_id.to_owned()).or_insert_with(BlankNode::fresh).clone())
    }

    fn literal(&self, value: &str, context: &Context) -> Literal {
        match &context.language {
            Some(language) => Literal::new_lang_dir_unchecked(
                value,
                language.as_ref(),
                context.direction,
            ),
            None => Literal::new_simple(value),
        }
    }

    fn element_iri(e: &Element) -> PResult<String> {
        if e.ns.is_empty() {
            return error(e, format!("élément sans espace de noms : {}", e.local));
        }
        Ok(format!("{}{}", e.ns, e.local))
    }

    /// `nodeElementList` : les enfants de `e` sont des éléments de nœud.
    fn node_elements(&mut self, e: &Element, context: &Context) -> PResult<Vec<Subject>> {
        let mut subjects = Vec::new();
        for child in &e.children {
            match child {
                Node::Element(n) => subjects.push(self.node_element(n, context)?),
                Node::Text(t) if !is_xml_whitespace(t) => {
                    return error(e, "texte inattendu entre des éléments de nœud");
                }
                _ => {}
            }
        }
        Ok(subjects)
    }

    /// Production `nodeElement` ; renvoie le sujet décrit.
    fn node_element(&mut self, e: &Element, parent: &Context) -> PResult<Subject> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return error(e, "document RDF/XML trop profondément imbriqué");
        }
        let context = self.context(e, parent)?;
        let iri = Self::element_iri(e)?;
        if let Some(
            local @ ("RDF" | "ID" | "about" | "parseType" | "resource" | "nodeID" | "datatype"
            | "li" | "aboutEach" | "aboutEachPrefix" | "bagID" | "annotation"
            | "annotationNodeID" | "version"),
        ) = rdf_local(&iri)
        {
            return error(e, format!("rdf:{local} ne peut pas être un élément de nœud"));
        }
        let attrs = attributes(e)?;
        let mut subject: Option<Subject> = None;
        for (attr_iri, value) in &attrs {
            let candidate = match rdf_local(attr_iri) {
                Some("ID") => Subject::NamedNode(self.id_iri(e, &context, value)?),
                Some("nodeID") => Subject::BlankNode(self.blank_node(e, value)?),
                Some("about") => Subject::NamedNode(self.resolve(e, &context, value)?),
                _ => continue,
            };
            if subject.replace(candidate).is_some() {
                return error(e, "rdf:ID, rdf:nodeID et rdf:about sont mutuellement exclusifs");
            }
        }
        let subject = subject.unwrap_or_else(|| Subject::BlankNode(BlankNode::fresh()));
        if iri != rdf::DESCRIPTION {
            self.emit(
                subject.clone(),
                NamedNode::new_unchecked(rdf::TYPE),
                Term::NamedNode(NamedNode::new_unchecked(iri)),
            );
        }
        for (attr_iri, value) in &attrs {
            match rdf_local(attr_iri) {
                Some("ID" | "nodeID" | "about") => {}
                Some("type") => {
                    let class = self.resolve(e, &context, value)?;
                    self.emit(
                        subject.clone(),
                        NamedNode::new_unchecked(rdf::TYPE),
                        Term::NamedNode(class),
                    );
                }
                _ => {
                    check_property_attribute(e, attr_iri)?;
                    let literal = self.literal(value, &context);
                    self.emit(
                        subject.clone(),
                        NamedNode::new_unchecked(attr_iri.as_str()),
                        Term::Literal(literal),
                    );
                }
            }
        }
        self.property_elements(e, &subject, &context)?;
        self.depth -= 1;
        Ok(subject)
    }

    /// `propertyEltList` : les enfants de `e` sont des éléments de propriété de `subject`.
    fn property_elements(
        &mut self,
        e: &Element,
        subject: &Subject,
        context: &Context,
    ) -> PResult<()> {
        let mut li_counter = 1usize;
        for child in &e.children {
            match child {
                Node::Element(p) => self.property_element(p, subject, context, &mut li_counter)?,
                Node::Text(t) if !is_xml_whitespace(t) => {
                    return error(e, "texte inattendu entre des éléments de propriété");
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Émet le triplet d'un élément de propriété, puis sa réification (`rdf:ID`) et son
    /// triplet réifiant (`rdf:annotation`, `rdf:annotationNodeID`) éventuels.
    fn statement(
        &mut self,
        subject: &Subject,
        predicate: &NamedNode,
        object: Term,
        id: Option<NamedNode>,
        annotation: Option<Subject>,
    ) {
        self.emit(subject.clone(), predicate.clone(), object.clone());
        if let Some(reifier) = annotation {
            self.emit(
                reifier,
                NamedNode::new_unchecked(rdf::REIFIES),
                Term::Triple(Box::new(Triple {
                    subject: subject.clone(),
                    predicate: predicate.clone(),
                    object: object.clone(),
                })),
            );
        }
        if let Some(id) = id {
            let statement = Subject::NamedNode(id);
            let named = NamedNode::new_unchecked;
            self.emit(statement.clone(), named(rdf::TYPE), Term::NamedNode(named(rdf::STATEMENT)));
            self.emit(statement.clone(), named(rdf::SUBJECT), Term::from(subject.clone()));
            self.emit(statement.clone(), named(rdf::PREDICATE), Term::NamedNode(predicate.clone()));
            self.emit(statement, named(rdf::OBJECT), object);
        }
    }

    /// Production `propertyElt` et ses sept variantes.
    fn property_element(
        &mut self,
        e: &Element,
        subject: &Subject,
        parent: &Context,
        li_counter: &mut usize,
    ) -> PResult<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return error(e, "document RDF/XML trop profondément imbriqué");
        }
        let context = self.context(e, parent)?;
        let iri = Self::element_iri(e)?;
        let predicate = match rdf_local(&iri) {
            Some("li") => {
                let n = *li_counter;
                *li_counter += 1;
                NamedNode::new_unchecked(format!("{}_{n}", rdf::NS))
            }
            Some(
                local @ ("RDF" | "ID" | "about" | "parseType" | "resource" | "nodeID" | "datatype"
                | "Description" | "aboutEach" | "aboutEachPrefix" | "bagID" | "annotation"
                | "annotationNodeID" | "version"),
            ) => {
                return error(e, format!("rdf:{local} ne peut pas être un élément de propriété"));
            }
            _ => NamedNode::new_unchecked(iri),
        };

        let mut id = None;
        let mut annotation: Option<Subject> = None;
        let mut parse_type = None;
        let mut resource = None;
        let mut node_id = None;
        let mut datatype = None;
        let mut property_attrs: Vec<(String, &str)> = Vec::new();
        for (attr_iri, value) in attributes(e)? {
            match rdf_local(&attr_iri) {
                Some("ID") => id = Some(self.id_iri(e, &context, value)?),
                Some("annotation") | Some("annotationNodeID") => {
                    let reifier = if attr_iri.ends_with("NodeID") {
                        Subject::BlankNode(self.blank_node(e, value)?)
                    } else {
                        Subject::NamedNode(self.resolve(e, &context, value)?)
                    };
                    if annotation.replace(reifier).is_some() {
                        return error(e, "rdf:annotation et rdf:annotationNodeID sont exclusifs");
                    }
                }
                Some("parseType") => parse_type = Some(value),
                Some("resource") => resource = Some(value),
                Some("nodeID") => node_id = Some(value),
                Some("datatype") => datatype = Some(value),
                _ => {
                    if rdf_local(&attr_iri) != Some("type") {
                        check_property_attribute(e, &attr_iri)?;
                    }
                    property_attrs.push((attr_iri, value));
                }
            }
        }

        if let Some(parse_type) = parse_type {
            if resource.is_some() || node_id.is_some() || datatype.is_some()
                || !property_attrs.is_empty()
            {
                return error(e, "attribut incompatible avec rdf:parseType");
            }
            match parse_type {
                "Resource" => {
                    let node = Subject::BlankNode(BlankNode::fresh());
                    self.statement(subject, &predicate, Term::from(node.clone()), id, annotation);
                    self.property_elements(e, &node, &context)?;
                }
                "Collection" => {
                    let items = self.node_elements(e, &context)?;
                    let cells: Vec<BlankNode> = items.iter().map(|_| BlankNode::fresh()).collect();
                    let nil = || Term::NamedNode(NamedNode::new_unchecked(rdf::NIL));
                    let head = cells.first().map_or_else(nil, |c| Term::BlankNode(c.clone()));
                    self.statement(subject, &predicate, head, id, annotation);
                    for (i, (cell, item)) in cells.iter().zip(items).enumerate() {
                        self.emit(
                            Subject::BlankNode(cell.clone()),
                            NamedNode::new_unchecked(rdf::FIRST),
                            Term::from(item),
                        );
                        let rest = cells.get(i + 1).map_or_else(nil, |c| Term::BlankNode(c.clone()));
                        self.emit(
                            Subject::BlankNode(cell.clone()),
                            NamedNode::new_unchecked(rdf::REST),
                            rest,
                        );
                    }
                }
                "Triple" if context.rdf12 => {
                    if id.is_some() || annotation.is_some() {
                        return error(e, "attribut incompatible avec rdf:parseType=\"Triple\"");
                    }
                    self.collectors.push(Vec::new());
                    let result = self.node_elements(e, &context);
                    let mut triples = self.collectors.pop().unwrap_or_default();
                    result?;
                    if triples.len() != 1 {
                        return error(
                            e,
                            format!(
                                "rdf:parseType=\"Triple\" doit décrire exactement un triplet \
                                 ({} trouvés)",
                                triples.len()
                            ),
                        );
                    }
                    let triple = triples.pop().expect("un triplet");
                    self.emit(subject.clone(), predicate, Term::Triple(Box::new(triple)));
                }
                // Sans annonce de version 1.2, le terme-triplet est ignoré.
                "Triple" => {}
                _ => {
                    let lexical = xml::canonicalize(&e.children);
                    let literal =
                        Literal::new_typed(lexical, NamedNode::new_unchecked(rdf::XML_LITERAL));
                    self.statement(subject, &predicate, Term::Literal(literal), id, annotation);
                }
            }
            self.depth -= 1;
            return Ok(());
        }

        let mut child_elements = e.child_elements();
        if let Some(child) = child_elements.next() {
            // resourcePropertyElt
            if child_elements.next().is_some() {
                return error(e, "un élément de propriété ne peut contenir qu'un élément de nœud");
            }
            let has_text = e.children.iter().any(|n| match n {
                Node::Text(t) => !is_xml_whitespace(t),
                _ => false,
            });
            if has_text {
                return error(e, "texte inattendu à côté d'un élément de nœud");
            }
            if resource.is_some() || node_id.is_some() || datatype.is_some()
                || !property_attrs.is_empty()
            {
                return error(e, "attribut interdit sur un élément de propriété non vide");
            }
            let object = self.node_element(child, &context)?;
            self.statement(subject, &predicate, Term::from(object), id, annotation);
        } else {
            let mut text = String::new();
            for n in &e.children {
                if let Node::Text(t) = n {
                    text.push_str(t);
                }
            }
            if resource.is_some() || node_id.is_some() || !property_attrs.is_empty() {
                // emptyPropertyElt désignant une ressource
                if !is_xml_whitespace(&text) {
                    return error(e, "contenu textuel interdit avec rdf:resource ou rdf:nodeID");
                }
                if datatype.is_some() || (resource.is_some() && node_id.is_some()) {
                    return error(e, "rdf:resource, rdf:nodeID et rdf:datatype sont exclusifs");
                }
                let object = match (resource, node_id) {
                    (Some(r), _) => Subject::NamedNode(self.resolve(e, &context, r)?),
                    (None, Some(n)) => Subject::BlankNode(self.blank_node(e, n)?),
                    (None, None) => Subject::BlankNode(BlankNode::fresh()),
                };
                for (attr_iri, value) in property_attrs {
                    if rdf_local(&attr_iri) == Some("type") {
                        let class = self.resolve(e, &context, value)?;
                        self.emit(
                            object.clone(),
                            NamedNode::new_unchecked(rdf::TYPE),
                            Term::NamedNode(class),
                        );
                    } else {
                        let literal = self.literal(value, &context);
                        self.emit(
                            object.clone(),
                            NamedNode::new_unchecked(attr_iri),
                            Term::Literal(literal),
                        );
                    }
                }
                self.statement(subject, &predicate, Term::from(object), id, annotation);
            } else {
                // literalPropertyElt, ou emptyPropertyElt donnant un littéral vide
                let literal = match datatype {
                    Some(d) => Literal::new_typed(text, self.resolve(e, &context, d)?),
                    None => self.literal(&text, &context),
                };
                self.statement(subject, &predicate, Term::Literal(literal), id, annotation);
            }
        }
        self.depth -= 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(doc: &str) -> Result<Vec<String>, SyntaxError> {
        let mut out = Vec::new();
        parse_str(doc, Some("http://base/doc"), &mut |q| out.push(q.to_string()))?;
        Ok(out)
    }

    const HEADER: &str = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
        xmlns:ex="http://e/" xmlns:its="http://www.w3.org/2005/11/its""#;

    #[test]
    fn node_and_property_elements() {
        let doc = format!(
            r##"{HEADER}>
  <ex:C rdf:about="s" ex:attr="v" xml:lang="fr">
    <ex:p rdf:resource="#o"/>
    <ex:q>texte</ex:q>
    <ex:r rdf:datatype="http://www.w3.org/2001/XMLSchema#integer">1</ex:r>
    <ex:s xml:lang=""></ex:s>
    <rdf:li>a</rdf:li>
    <rdf:li>b</rdf:li>
    <ex:t rdf:ID="st">x</ex:t>
  </ex:C>
</rdf:RDF>"##
        );
        let lines = parse(&doc).unwrap();
        let ty = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
        assert_eq!(lines[0], format!("<http://base/s> {ty} <http://e/C> ."));
        assert_eq!(lines[1], "<http://base/s> <http://e/attr> \"v\"@fr .");
        assert_eq!(lines[2], "<http://base/s> <http://e/p> <http://base/doc#o> .");
        assert_eq!(lines[3], "<http://base/s> <http://e/q> \"texte\"@fr .");
        assert!(lines[4].ends_with("\"1\"^^<http://www.w3.org/2001/XMLSchema#integer> ."));
        assert_eq!(lines[5], "<http://base/s> <http://e/s> \"\" .");
        assert!(lines[6].contains("22-rdf-syntax-ns#_1> \"a\"@fr"));
        assert!(lines[7].contains("22-rdf-syntax-ns#_2> \"b\"@fr"));
        assert_eq!(lines.len(), 8 + 5);
        assert!(lines[9].starts_with("<http://base/doc#st> "));
    }

    #[test]
    fn parse_types() {
        let doc = format!(
            r#"{HEADER} rdf:version="1.2">
  <rdf:Description rdf:about="http://e/s">
    <ex:res rdf:parseType="Resource"><ex:p>v</ex:p></ex:res>
    <ex:col rdf:parseType="Collection"><rdf:Description rdf:about="http://e/a"/><ex:B/></ex:col>
    <ex:lit rdf:parseType="Literal"><ex:b>x</ex:b> &amp;</ex:lit>
    <ex:tt rdf:parseType="Triple">
      <rdf:Description rdf:about="http://e/x"><ex:y xml:lang="ar" its:dir="rtl">z</ex:y></rdf:Description>
    </ex:tt>
    <ex:ann rdf:annotation="http://e/r" rdf:resource="http://e/o"/>
  </rdf:Description>
</rdf:RDF>"#
        );
        let lines = parse(&doc).unwrap();
        assert!(lines.iter().any(|l| l.ends_with("<http://e/p> \"v\" .")));
        assert_eq!(lines.iter().filter(|l| l.contains("22-rdf-syntax-ns#first>")).count(), 2);
        assert!(lines.iter().any(|l| l.ends_with("22-rdf-syntax-ns#nil> .")));
        assert!(lines.iter().any(|l| l.contains(
            "\"<ex:b xmlns:ex=\\\"http://e/\\\">x</ex:b> &amp;\"^^<http://www.w3.org/1999/02/22-rdf-syntax-ns#XMLLiteral>"
        )));
        assert!(lines.iter().any(|l| l
            == "<http://e/s> <http://e/tt> <<( <http://e/x> <http://e/y> \"z\"@ar--rtl )>> ."));
        assert!(lines.iter().any(|l| l
            == "<http://e/r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> \
                <<( <http://e/s> <http://e/ann> <http://e/o> )>> ."));
    }

    #[test]
    fn rejects_invalid_documents() {
        let bad = [
            r#"><rdf:Description rdf:about="a" rdf:nodeID="b"/></rdf:RDF>"#,
            r#"><rdf:Description rdf:ID="a"/><rdf:Description rdf:ID="a"/></rdf:RDF>"#,
            r#"><rdf:Description rdf:ID="1a"/></rdf:RDF>"#,
            r#"><rdf:li/></rdf:RDF>"#,
            r#"><rdf:Description><rdf:Description/></rdf:Description></rdf:RDF>"#,
            r#"><rdf:Description><ex:p rdf:resource="a" rdf:nodeID="b"/></rdf:Description></rdf:RDF>"#,
            r#"><rdf:Description><ex:p><ex:A/><ex:B/></ex:p></rdf:Description></rdf:RDF>"#,
            r#"><rdf:Description rdf:bagID="b"/></rdf:RDF>"#,
            r#"><rdf:Description>texte</rdf:Description></rdf:RDF>"#,
            r#" rdf:version="1.2"><rdf:Description><ex:p rdf:parseType="Triple"><ex:A/><ex:B/></ex:p></rdf:Description></rdf:RDF>"#,
        ];
        for tail in bad {
            let doc = format!("{HEADER}{tail}");
            assert!(parse(&doc).is_err(), "devrait être refusé : {tail}");
        }
    }
}
