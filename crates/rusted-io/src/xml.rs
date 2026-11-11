//! Mini-analyseur XML 1.0 avec espaces de noms, produisant un arbre.
//!
//! Suffisant pour RDF/XML et le format de résultats SPARQL XML : éléments, attributs,
//! texte, sections CDATA, références de caractères, entités prédéfinies et entités
//! internes déclarées dans le sous-ensemble interne de la DTD. Les DTD externes ne sont
//! pas lues et aucune validation n'est faite.

use crate::SyntaxError;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::fmt::Write;

/// Espace de noms réservé du préfixe `xml`.
pub const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

/// Imbrication maximale des éléments. L'analyse est récursive (environ 1 Kio de pile
/// par niveau) ; la borne laisse passer les résultats SPARQL dont les termes-triplets
/// ont l'imbrication maximale (deux éléments par niveau).
const MAX_DEPTH: usize = 2 * rusted_model::MAX_TRIPLE_TERM_DEPTH + 24;
const MAX_ENTITY_EXPANSION: usize = 1 << 20;

/// Attribut d'un élément (hors déclarations d'espaces de noms).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub prefix: String,
    pub local: String,
    /// Espace de noms résolu ; vide pour un attribut sans préfixe. L'IRI est partagée
    /// avec la déclaration : un document ne la tient qu'une fois par déclaration.
    pub ns: Arc<str>,
    pub value: String,
}

/// Élément XML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    /// Position de la balise ouvrante (ligne et colonne à partir de 1).
    pub line: usize,
    pub column: usize,
    pub prefix: String,
    pub local: String,
    /// Espace de noms résolu ; vide si l'élément n'en a pas. L'IRI est partagée avec la
    /// déclaration (voir [`Attribute::ns`]) : l'arbre reste proportionnel au texte, même
    /// si mille éléments emploient un espace de noms très long.
    pub ns: Arc<str>,
    pub attributes: Vec<Attribute>,
    /// Déclarations d'espaces de noms portées par cet élément (préfixe, IRI).
    pub ns_decls: Vec<(String, String)>,
    pub children: Vec<Node>,
}

/// Nœud enfant d'un élément.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Element(Element),
    Text(String),
    Comment(String),
    /// Instruction de traitement : cible et données.
    ProcessingInstruction(String, String),
}

impl Element {
    /// Valeur de l'attribut d'espace de noms `ns` et de nom local `local`.
    pub fn attr(&self, ns: &str, local: &str) -> Option<&str> {
        self.attributes.iter().find(|a| &*a.ns == ns && a.local == local).map(|a| a.value.as_str())
    }

    /// Vrai si l'élément porte ce nom qualifié.
    pub fn is(&self, ns: &str, local: &str) -> bool {
        &*self.ns == ns && self.local == local
    }

    /// Éléments enfants.
    pub fn child_elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            _ => None,
        })
    }

    /// Premier enfant portant ce nom.
    pub fn child(&self, ns: &str, local: &str) -> Option<&Element> {
        self.child_elements().find(|e| e.is(ns, local))
    }

    /// Concaténation du texte de tous les descendants.
    pub fn text(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out
    }

    fn collect_text(&self, out: &mut String) {
        for child in &self.children {
            match child {
                Node::Text(t) => out.push_str(t),
                Node::Element(e) => e.collect_text(out),
                Node::Comment(_) | Node::ProcessingInstruction(..) => {}
            }
        }
    }

    /// Nom qualifié tel qu'écrit dans le document.
    pub fn qname(&self) -> String {
        if self.prefix.is_empty() {
            self.local.clone()
        } else {
            format!("{}:{}", self.prefix, self.local)
        }
    }
}

/// Écrit du texte XML en échappant `&`, `<` et `>`.
pub fn escape_text<W: Write>(out: &mut W, s: &str) -> std::fmt::Result {
    let mut start = 0;
    for (i, c) in s.char_indices() {
        let escape = match c {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '\r' => "&#xD;",
            _ => continue,
        };
        out.write_str(&s[start..i])?;
        out.write_str(escape)?;
        start = i + 1;
    }
    out.write_str(&s[start..])
}

/// Écrit une valeur d'attribut XML (sans les guillemets) en échappant ce qui doit l'être.
pub fn escape_attribute<W: Write>(out: &mut W, s: &str) -> std::fmt::Result {
    let mut start = 0;
    for (i, c) in s.char_indices() {
        let escape = match c {
            '&' => "&amp;",
            '<' => "&lt;",
            '"' => "&quot;",
            '\t' => "&#x9;",
            '\n' => "&#xA;",
            '\r' => "&#xD;",
            _ => continue,
        };
        out.write_str(&s[start..i])?;
        out.write_str(escape)?;
        start = i + 1;
    }
    out.write_str(&s[start..])
}

/// Déclarations d'espaces de noms déjà écrites par les éléments ouverts d'une forme
/// canonique : pour chaque préfixe, les IRI rendues (la dernière est en vigueur), et
/// l'ordre des ajouts pour les retirer à la fermeture d'un élément. La recherche d'un
/// préfixe ne dépend pas du nombre de déclarations rendues.
#[derive(Default)]
struct Rendered<'t> {
    order: Vec<&'t str>,
    bound: HashMap<&'t str, Vec<&'t str>>,
}

impl<'t> Rendered<'t> {
    fn current(&self, prefix: &str) -> Option<&'t str> {
        self.bound.get(prefix).and_then(|rendered| rendered.last().copied())
    }

    fn push(&mut self, prefix: &'t str, ns: &'t str) {
        self.bound.entry(prefix).or_default().push(ns);
        self.order.push(prefix);
    }

    /// Retire les déclarations ajoutées depuis que `order` avait `mark` entrées.
    fn truncate(&mut self, mark: usize) {
        while self.order.len() > mark {
            let Some(prefix) = self.order.pop() else { break };
            if let Some(rendered) = self.bound.get_mut(prefix) {
                rendered.pop();
            }
        }
    }
}

fn c14n_element<'t>(e: &'t Element, rendered: &mut Rendered<'t>, out: &mut String) {
    // Préfixes visiblement utilisés par l'élément et ses attributs.
    let mut needed: Vec<(&'t str, &'t str)> = vec![(e.prefix.as_str(), &*e.ns)];
    for a in &e.attributes {
        if !a.prefix.is_empty() && &*a.ns != XML_NS {
            needed.push((a.prefix.as_str(), &*a.ns));
        }
    }
    needed.sort_unstable();
    needed.dedup();
    let mark = rendered.order.len();
    out.push('<');
    out.push_str(&e.qname());
    for (prefix, ns) in needed {
        let current = rendered.current(prefix);
        if current == Some(ns) || (current.is_none() && prefix.is_empty() && ns.is_empty()) {
            continue;
        }
        if prefix.is_empty() {
            out.push_str(" xmlns=\"");
        } else {
            out.push_str(" xmlns:");
            out.push_str(prefix);
            out.push_str("=\"");
        }
        let _ = escape_attribute(out, ns);
        out.push('"');
        rendered.push(prefix, ns);
    }
    let mut attributes: Vec<&Attribute> = e.attributes.iter().collect();
    attributes.sort_by(|a, b| (&a.ns, &a.local).cmp(&(&b.ns, &b.local)));
    for a in attributes {
        out.push(' ');
        if !a.prefix.is_empty() {
            out.push_str(&a.prefix);
            out.push(':');
        }
        out.push_str(&a.local);
        out.push_str("=\"");
        let _ = escape_attribute(out, &a.value);
        out.push('"');
    }
    out.push('>');
    c14n_nodes(&e.children, rendered, out);
    out.push_str("</");
    out.push_str(&e.qname());
    out.push('>');
    rendered.truncate(mark);
}

fn c14n_nodes<'t>(nodes: &'t [Node], rendered: &mut Rendered<'t>, out: &mut String) {
    for node in nodes {
        match node {
            Node::Element(e) => c14n_element(e, rendered, out),
            Node::Text(t) => {
                let _ = escape_text(out, t);
            }
            Node::Comment(c) => {
                out.push_str("<!--");
                out.push_str(c);
                out.push_str("-->");
            }
            Node::ProcessingInstruction(target, data) => {
                out.push_str("<?");
                out.push_str(target);
                if !data.is_empty() {
                    out.push(' ');
                    out.push_str(data);
                }
                out.push_str("?>");
            }
        }
    }
}

/// Sérialise une suite de nœuds en XML canonique exclusif (avec commentaires) : c'est
/// la forme lexicale des littéraux `rdf:XMLLiteral` produits par RDF/XML.
pub fn canonicalize(nodes: &[Node]) -> String {
    let mut out = String::new();
    c14n_nodes(nodes, &mut Rendered::default(), &mut out);
    out
}

/// Vrai si `s` est un `NCName` XML (approximation fondée sur les classes de noms RDF).
pub fn is_nc_name(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c == '_' || crate::chars::is_pn_chars_base(c) => {}
        _ => return false,
    }
    chars.all(|c| c == '.' || crate::chars::is_pn_chars(c))
}

/// Filtre appelé pour chaque élément terminé, avec les noms locaux de ses ancêtres (du
/// plus lointain au plus proche). Il rend l'élément s'il doit rester dans l'arbre,
/// `None` s'il l'a traité, ou un message d'erreur.
pub type ElementFilter<'f> = dyn FnMut(&[&str], Element) -> Result<Option<Element>, String> + 'f;

struct Parser<'a, 'r, 'f> {
    s: &'a str,
    i: usize,
    entities: HashMap<String, String>,
    /// Espaces de noms en vigueur : pour chaque préfixe, les IRI (partagées) que lui
    /// lient les éléments ouverts, de la plus lointaine à la plus proche. La recherche
    /// d'un préfixe ne dépend donc pas du nombre de déclarations.
    ns_bindings: HashMap<&'a str, Vec<Arc<str>>>,
    /// Espace de noms vide, partagé par tous les nœuds qui n'en ont pas.
    no_ns: Arc<str>,
    depth: usize,
    expanded: usize,
    /// Dernière position convertie : (décalage, ligne, colonne).
    position_cache: (usize, usize, usize),
    /// Noms locaux des éléments ouverts.
    open: Vec<&'a str>,
    filter: Option<&'r mut ElementFilter<'f>>,
    /// Mémoire estimée de l'arbre retenu, et sa borne.
    tree_bytes: usize,
    tree_limit: usize,
    too_large: bool,
}

type XResult<T> = Result<T, SyntaxError>;

/// Échec d'une analyse sous borne de mémoire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundedError {
    /// Le document n'est pas du XML bien formé, ou le filtre l'a refusé.
    Syntax(SyntaxError),
    /// L'arbre retenu dépasse la borne.
    TooLarge,
}

// Estimation de la mémoire de l'arbre. Les vecteurs d'enfants sont comptés à leur
// capacité réelle ; le reste par les constantes ci-dessous, choisies pour majorer ce
// que l'allocateur accorde vraiment (mesure : réel/estimé de 0,8 à 1,0).

/// Case d'un nœud dans le vecteur des enfants de son parent.
const NODE_SIZE: usize = std::mem::size_of::<Node>();
/// Attribut, hors texte : sa case provisoire pendant la lecture de la balise (vecteur
/// qui croît par doublement, et ensemble des noms au-delà de quelques attributs), sa
/// case définitive, et les blocs de ses chaînes courtes.
const ATTRIBUTE_BYTES: usize = 2 * std::mem::size_of::<(&str, String)>() + std::mem::size_of::<Attribute>() + 144;
/// Déclaration d'espace de noms, hors texte : elle est retenue par l'élément et par la
/// pile des espaces de noms.
const NS_DECL_BYTES: usize = 3 * std::mem::size_of::<(String, String)>();

/// Mémoire d'une chaîne allouée de `len` octets, bloc de l'allocateur compris.
const fn heap(len: usize) -> usize {
    if len == 0 {
        0
    } else if len < 8 {
        32
    } else {
        len + 24
    }
}

/// Nombre d'attributs au-delà duquel les doublons se cherchent dans un ensemble.
const MANY_ATTRIBUTES: usize = 16;

/// Analyse un document XML et renvoie son élément racine.
pub fn parse(input: &str) -> XResult<Element> {
    match parse_bounded(input, usize::MAX, None) {
        Ok(root) => Ok(root),
        Err(BoundedError::Syntax(error)) => Err(error),
        Err(BoundedError::TooLarge) => Err(SyntaxError::new(1, 1, TOO_LARGE)),
    }
}

const TOO_LARGE: &str = "document XML trop volumineux pour la mémoire disponible";

/// Analyse un document XML sous contrôle de la mémoire.
///
/// L'arbre d'un document occupe bien plus de mémoire que son texte (un élément vide de
/// quatre octets en demande deux cents, et chaque élément porte une copie de l'IRI de
/// son espace de noms). `max_tree_bytes` borne la taille estimée de l'arbre retenu ;
/// `filter`, appelé pour chaque élément terminé, permet de traiter des éléments au fil
/// de la lecture sans les retenir.
pub fn parse_bounded(
    input: &str,
    max_tree_bytes: usize,
    filter: Option<&mut ElementFilter<'_>>,
) -> Result<Element, BoundedError> {
    let mut too_large = false;
    parse_inner(input, max_tree_bytes, filter, &mut too_large)
        .map_err(|error| if too_large { BoundedError::TooLarge } else { BoundedError::Syntax(error) })
}

fn parse_inner(
    input: &str,
    max_tree_bytes: usize,
    filter: Option<&mut ElementFilter<'_>>,
    too_large: &mut bool,
) -> XResult<Element> {
    let normalized;
    let input = if input.contains('\r') {
        normalized = input.replace("\r\n", "\n").replace('\r', "\n");
        normalized.as_str()
    } else {
        input
    };
    let mut p = Parser {
        s: input,
        i: 0,
        entities: HashMap::new(),
        ns_bindings: HashMap::from([("xml", vec![Arc::from(XML_NS)])]),
        no_ns: Arc::from(""),
        depth: 0,
        expanded: 0,
        position_cache: (0, 1, 1),
        open: Vec::new(),
        filter,
        tree_bytes: 0,
        tree_limit: max_tree_bytes,
        too_large: false,
    };
    let result = p.document();
    *too_large = p.too_large;
    result
}

impl<'a> Parser<'a, '_, '_> {
    fn document(&mut self) -> XResult<Element> {
        if self.s.starts_with('\u{FEFF}') {
            self.i = '\u{FEFF}'.len_utf8();
        }
        self.misc(true)?;
        if self.peek() != Some(b'<') {
            return self.error("élément racine attendu");
        }
        let Some(root) = self.element()? else {
            return self.error("l'élément racine a été consommé par le filtre");
        };
        self.misc(false)?;
        if self.i != self.s.len() {
            return self.error("contenu inattendu après l'élément racine");
        }
        Ok(root)
    }

    /// Compte `bytes` octets de plus dans l'arbre retenu.
    fn grow(&mut self, bytes: usize) -> XResult<()> {
        self.tree_bytes = self.tree_bytes.saturating_add(bytes);
        if self.tree_bytes > self.tree_limit {
            self.too_large = true;
            return self.error(TOO_LARGE);
        }
        Ok(())
    }

    fn error<T>(&self, message: impl Into<String>) -> XResult<T> {
        Err(SyntaxError::at(self.s, self.i, message))
    }

    fn peek(&self) -> Option<u8> {
        self.s.as_bytes().get(self.i).copied()
    }

    fn rest(&self) -> &'a str {
        &self.s[self.i..]
    }

    /// Ligne et colonne d'un décalage. Les appels se font par décalages croissants, et
    /// chacun ne parcourt que le texte lu depuis le précédent : le coût total reste
    /// linéaire, même pour un document écrit sur une seule ligne (la colonne n'est pas
    /// recomptée depuis le début de la ligne).
    fn position(&mut self, offset: usize) -> (usize, usize) {
        let (mut last, mut line, mut column) = self.position_cache;
        if offset < last {
            (last, line, column) = (0, 1, 1);
        }
        for byte in &self.s.as_bytes()[last..offset] {
            if *byte == b'\n' {
                line += 1;
                column = 1;
            } else if *byte & 0xC0 != 0x80 {
                // Tout octet qui n'est pas un octet de continuation commence un caractère.
                column += 1;
            }
        }
        self.position_cache = (offset, line, column);
        (line, column)
    }

    fn skip_ws(&mut self) -> bool {
        let start = self.i;
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
        self.i > start
    }

    fn skip_until(&mut self, end: &str, what: &str) -> XResult<()> {
        match self.rest().find(end) {
            Some(n) => {
                self.i += n + end.len();
                Ok(())
            }
            None => self.error(format!("{what} non terminé")),
        }
    }

    fn misc(&mut self, allow_doctype: bool) -> XResult<()> {
        loop {
            self.skip_ws();
            let rest = self.rest();
            if rest.starts_with("<?") {
                self.skip_until("?>", "instruction de traitement")?;
            } else if rest.starts_with("<!--") {
                self.skip_until("-->", "commentaire")?;
            } else if allow_doctype && rest.starts_with("<!DOCTYPE") {
                self.doctype()?;
            } else {
                return Ok(());
            }
        }
    }

    fn quoted(&mut self) -> XResult<&'a str> {
        let quote = match self.peek() {
            Some(q @ (b'"' | b'\'')) => q,
            _ => return self.error("valeur entre guillemets attendue"),
        };
        let start = self.i + 1;
        match self.s[start..].find(quote as char) {
            Some(n) => {
                self.i = start + n + 1;
                Ok(&self.s[start..start + n])
            }
            None => self.error("valeur entre guillemets non terminée"),
        }
    }

    fn doctype(&mut self) -> XResult<()> {
        self.i += "<!DOCTYPE".len();
        loop {
            match self.peek() {
                None => return self.error("DOCTYPE non terminé"),
                Some(b'>') => {
                    self.i += 1;
                    return Ok(());
                }
                Some(b'"' | b'\'') => {
                    self.quoted()?;
                }
                Some(b'[') => {
                    self.i += 1;
                    self.internal_subset()?;
                }
                Some(_) => self.i += 1,
            }
        }
    }

    fn internal_subset(&mut self) -> XResult<()> {
        loop {
            self.skip_ws();
            let rest = self.rest();
            if rest.starts_with(']') {
                self.i += 1;
                return Ok(());
            } else if rest.starts_with("<!--") {
                self.skip_until("-->", "commentaire")?;
            } else if rest.starts_with("<?") {
                self.skip_until("?>", "instruction de traitement")?;
            } else if rest.starts_with("<!ENTITY") {
                self.i += "<!ENTITY".len();
                self.skip_ws();
                let parameter = self.peek() == Some(b'%');
                if parameter {
                    self.i += 1;
                    self.skip_ws();
                }
                let name = self.name()?.to_owned();
                self.skip_ws();
                if matches!(self.peek(), Some(b'"' | b'\'')) {
                    let value = self.quoted()?;
                    if !parameter {
                        self.entities.entry(name).or_insert_with(|| value.to_owned());
                    }
                }
                self.skip_declaration()?;
            } else if rest.starts_with("<!") {
                self.skip_declaration()?;
            } else if rest.starts_with('%') {
                self.skip_until(";", "référence d'entité paramètre")?;
            } else {
                return self.error("déclaration inattendue dans la DTD");
            }
        }
    }

    fn skip_declaration(&mut self) -> XResult<()> {
        loop {
            match self.peek() {
                None => return self.error("déclaration non terminée"),
                Some(b'>') => {
                    self.i += 1;
                    return Ok(());
                }
                Some(b'"' | b'\'') => {
                    self.quoted()?;
                }
                Some(_) => self.i += 1,
            }
        }
    }

    fn name(&mut self) -> XResult<&'a str> {
        let start = self.i;
        for (off, c) in self.s[start..].char_indices() {
            let ok = if off == 0 {
                c == '_' || c == ':' || c.is_alphabetic()
            } else {
                c == '_' || c == ':' || c == '-' || c == '.' || c.is_alphanumeric() || c == '\u{B7}'
            };
            if !ok {
                self.i = start + off;
                break;
            }
            self.i = start + off + c.len_utf8();
        }
        if self.i == start {
            return self.error("nom XML attendu");
        }
        Ok(&self.s[start..self.i])
    }

    /// Développe les références de caractères et d'entités de `raw`.
    fn expand(&mut self, raw: &str, attribute: bool, level: usize) -> XResult<String> {
        let mut out = String::with_capacity(raw.len());
        let mut rest = raw;
        loop {
            let Some(amp) = rest.find('&') else {
                self.push_chunk(&mut out, rest, attribute);
                return Ok(out);
            };
            self.push_chunk(&mut out, &rest[..amp], attribute);
            let after = &rest[amp + 1..];
            let Some(semi) = after.find(';') else {
                return self.error("référence d'entité non terminée");
            };
            let name = &after[..semi];
            rest = &after[semi + 1..];
            if let Some(code) = name.strip_prefix('#') {
                let value = match code.strip_prefix('x') {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => code.parse::<u32>().ok(),
                };
                match value.and_then(char::from_u32) {
                    Some(c) => out.push(c),
                    None => return self.error("référence de caractère invalide"),
                }
                continue;
            }
            match name {
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "amp" => out.push('&'),
                "apos" => out.push('\''),
                "quot" => out.push('"'),
                _ => {
                    let Some(value) = self.entities.get(name).cloned() else {
                        return self.error(format!("entité non déclarée : &{name};"));
                    };
                    if level >= 16 {
                        return self.error("entités imbriquées trop profondément");
                    }
                    self.expanded += value.len();
                    if self.expanded > MAX_ENTITY_EXPANSION {
                        return self.error("développement d'entités trop volumineux");
                    }
                    let expanded = self.expand(&value, attribute, level + 1)?;
                    out.push_str(&expanded);
                }
            }
        }
    }

    fn push_chunk(&self, out: &mut String, chunk: &str, attribute: bool) {
        if attribute && chunk.contains(['\t', '\n', '\r']) {
            out.extend(chunk.chars().map(|c| if matches!(c, '\t' | '\n' | '\r') { ' ' } else { c }));
        } else {
            out.push_str(chunk);
        }
    }

    fn lookup_ns(&self, prefix: &str) -> Option<&Arc<str>> {
        self.ns_bindings.get(prefix).and_then(|bound| bound.last())
    }

    /// Analyse un élément ; `None` si le filtre l'a consommé.
    fn element(&mut self) -> XResult<Option<Element>> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.error("document XML trop profondément imbriqué");
        }
        // Tout ce que l'élément retient est compté à partir d'ici, et décompté d'un
        // bloc si le filtre le consomme.
        let bytes_before = self.tree_bytes;
        let element_start = self.i;
        let (line, column) = self.position(element_start);
        self.i += 1;
        let qname = self.name()?;
        let mut raw_attributes: Vec<(&'a str, String)> = Vec::new();
        // Noms déjà lus, quand la balise porte beaucoup d'attributs : la recherche des
        // doublons reste linéaire en la taille de la balise.
        let mut names: Option<HashSet<&'a str>> = None;
        let empty;
        loop {
            let had_ws = self.skip_ws();
            match self.peek() {
                Some(b'/') => {
                    if !self.rest().starts_with("/>") {
                        return self.error("« /> » attendu");
                    }
                    self.i += 2;
                    empty = true;
                    break;
                }
                Some(b'>') => {
                    self.i += 1;
                    empty = false;
                    break;
                }
                Some(_) => {
                    if !had_ws {
                        return self.error("espace attendu avant un attribut");
                    }
                    let name = self.name()?;
                    self.skip_ws();
                    if self.peek() != Some(b'=') {
                        return self.error("« = » attendu après le nom d'attribut");
                    }
                    self.i += 1;
                    self.skip_ws();
                    let raw = self.quoted()?;
                    if raw.contains('<') {
                        return self.error("« < » interdit dans une valeur d'attribut");
                    }
                    let value = self.expand(raw, true, 0)?;
                    let duplicate = match &mut names {
                        Some(names) => !names.insert(name),
                        None => raw_attributes.iter().any(|(n, _)| *n == name),
                    };
                    if duplicate {
                        return self.error(format!("attribut dupliqué : {name}"));
                    }
                    self.grow(ATTRIBUTE_BYTES + name.len() + heap(value.len()))?;
                    raw_attributes.push((name, value));
                    if names.is_none() && raw_attributes.len() == MANY_ATTRIBUTES {
                        names = Some(raw_attributes.iter().map(|(n, _)| *n).collect());
                    }
                }
                None => return self.error("balise non terminée"),
            }
        }
        let mut ns_decls = Vec::new();
        // Préfixes que cet élément lie, à délier à sa fermeture.
        let mut declared: Vec<&'a str> = Vec::new();
        for (name, value) in &raw_attributes {
            let name: &'a str = name;
            // Chaque déclaration est retenue deux fois : par l'élément, et par la table
            // des espaces de noms en vigueur — dont les éléments et les attributs qui
            // emploient le préfixe partagent l'IRI au lieu de la recopier.
            let prefix = match name.strip_prefix("xmlns") {
                Some("") => "",
                Some(rest) => match rest.strip_prefix(':') {
                    Some(prefix) => prefix,
                    None => continue,
                },
                None => continue,
            };
            self.grow(NS_DECL_BYTES + 2 * (heap(prefix.len()) + heap(value.len())))?;
            ns_decls.push((prefix.to_owned(), value.clone()));
            self.ns_bindings.entry(prefix).or_default().push(Arc::from(value.as_str()));
            declared.push(prefix);
        }
        let (prefix, local) = match qname.split_once(':') {
            Some((p, l)) => (p, l),
            None => ("", qname),
        };
        let ns = match self.lookup_ns(prefix) {
            Some(ns) => Arc::clone(ns),
            None if prefix.is_empty() => Arc::clone(&self.no_ns),
            None => {
                self.i = element_start;
                return self.error(format!("préfixe d'espace de noms non déclaré : {prefix}"));
            }
        };
        self.grow(heap(prefix.len()) + heap(local.len()))?;
        let mut attributes = Vec::with_capacity(raw_attributes.len());
        for (name, value) in raw_attributes {
            if name == "xmlns" || name.starts_with("xmlns:") {
                continue;
            }
            let (a_prefix, a_local) = match name.split_once(':') {
                Some((p, l)) => (p, l),
                None => ("", name),
            };
            // L'attribut a été compté à sa lecture ; son espace de noms est partagé.
            let a_ns = if a_prefix.is_empty() {
                Arc::clone(&self.no_ns)
            } else {
                match self.lookup_ns(a_prefix) {
                    Some(ns) => Arc::clone(ns),
                    None => {
                        self.i = element_start;
                        return self
                            .error(format!("préfixe d'espace de noms non déclaré : {a_prefix}"));
                    }
                }
            };
            attributes.push(Attribute {
                prefix: a_prefix.to_owned(),
                local: a_local.to_owned(),
                ns: a_ns,
                value,
            });
        }
        let mut children = Vec::new();
        if !empty {
            self.open.push(local);
            self.content(&mut children)?;
            self.open.pop();
            // L'élément est complet : dans un arbre que l'on conserve, son vecteur
            // d'enfants est ramené à sa taille. Avec un filtre, les éléments sont pour la
            // plupart consommés aussitôt : réduire leurs vecteurs ne ferait que
            // fragmenter le tas (mesure : mémoire doublée à la lecture de résultats).
            if self.filter.is_none() {
                let capacity = children.capacity();
                children.shrink_to_fit();
                self.tree_bytes -= (capacity - children.capacity()) * NODE_SIZE;
            }
            // Balise fermante.
            self.i += 2;
            let closing = self.name()?;
            if closing != qname {
                return self.error(format!("balise fermante </{closing}> au lieu de </{qname}>"));
            }
            self.skip_ws();
            if self.peek() != Some(b'>') {
                return self.error("« > » attendu");
            }
            self.i += 1;
        }
        for prefix in declared {
            if let Some(bound) = self.ns_bindings.get_mut(prefix) {
                bound.pop();
                if bound.is_empty() {
                    self.ns_bindings.remove(prefix);
                }
            }
        }
        self.depth -= 1;
        let element = Element {
            line,
            column,
            prefix: prefix.to_owned(),
            local: local.to_owned(),
            ns,
            attributes,
            ns_decls,
            children,
        };
        let Some(filter) = self.filter.as_mut() else {
            return Ok(Some(element));
        };
        match filter(&self.open, element) {
            Ok(Some(element)) => Ok(Some(element)),
            Ok(None) => {
                // L'élément n'est pas retenu : sa mémoire est rendue.
                self.tree_bytes = bytes_before;
                Ok(None)
            }
            Err(message) => {
                self.i = element_start;
                self.error(message)
            }
        }
    }

    /// Ajoute un nœud aux enfants d'un élément. Le vecteur est compté à sa capacité :
    /// il naît avec une seule case (la plupart des éléments n'ont qu'un enfant, et
    /// une case pèse 160 octets), croît par doublement, et l'ancien tampon coexiste
    /// avec le nouveau le temps de la copie.
    fn push_node(&mut self, children: &mut Vec<Node>, node: Node) -> XResult<()> {
        let capacity = children.capacity();
        if children.len() == capacity {
            let larger = if capacity == 0 { 1 } else { capacity.saturating_mul(2) };
            self.grow(larger.saturating_mul(NODE_SIZE))?;
            children.reserve_exact(larger - capacity);
            // L'ancien tampon est rendu ; le nouveau a la capacité réellement accordée.
            self.tree_bytes -= capacity * NODE_SIZE;
            self.tree_bytes += (children.capacity() - larger) * NODE_SIZE;
        }
        children.push(node);
        Ok(())
    }

    fn push_text(&mut self, children: &mut Vec<Node>, text: &str) -> XResult<()> {
        if text.is_empty() {
            return Ok(());
        }
        if let Some(Node::Text(last)) = children.last_mut() {
            // La chaîne croît par doublement : compter ce qu'elle va réellement prendre.
            let needed = last.len() + text.len();
            if needed > last.capacity() {
                let larger = needed.max(last.capacity().saturating_mul(2));
                self.grow(larger - last.capacity())?;
                last.reserve_exact(larger - last.len());
            }
            last.push_str(text);
            Ok(())
        } else {
            self.grow(heap(text.len()))?;
            self.push_node(children, Node::Text(text.to_owned()))
        }
    }

    /// Contenu d'un élément ; s'arrête devant la balise fermante.
    fn content(&mut self, children: &mut Vec<Node>) -> XResult<()> {
        loop {
            let rest = self.rest();
            let Some(lt) = rest.find('<') else {
                return self.error("élément non terminé");
            };
            if lt > 0 {
                let raw = &rest[..lt];
                let text = self.expand(raw, false, 0)?;
                self.push_text(children, &text)?;
                self.i += lt;
            }
            let rest = self.rest();
            if rest.starts_with("</") {
                return Ok(());
            } else if let Some(comment) = rest.strip_prefix("<!--") {
                match comment.find("-->") {
                    Some(end) => {
                        self.grow(heap(end))?;
                        self.push_node(children, Node::Comment(comment[..end].to_owned()))?;
                        self.i += 4 + end + 3;
                    }
                    None => return self.error("commentaire non terminé"),
                }
            } else if let Some(cdata) = rest.strip_prefix("<![CDATA[") {
                match cdata.find("]]>") {
                    Some(end) => {
                        self.push_text(children, &cdata[..end])?;
                        self.i += "<![CDATA[".len() + end + 3;
                    }
                    None => return self.error("section CDATA non terminée"),
                }
            } else if let Some(pi) = rest.strip_prefix("<?") {
                match pi.find("?>") {
                    Some(end) => {
                        let body = &pi[..end];
                        let (target, data) = match body.find([' ', '\t', '\n']) {
                            Some(ws) => (&body[..ws], body[ws..].trim_start()),
                            None => (body, ""),
                        };
                        self.grow(heap(target.len()) + heap(data.len()))?;
                        let node = Node::ProcessingInstruction(target.to_owned(), data.to_owned());
                        self.push_node(children, node)?;
                        self.i += 2 + end + 2;
                    }
                    None => return self.error("instruction de traitement non terminée"),
                }
            } else if let Some(child) = self.element()? {
                self.push_node(children, Node::Element(child))?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_namespaced_documents() {
        let doc = r#"<?xml version="1.0"?>
<!DOCTYPE r [ <!ENTITY e "http://e/"> <!-- c --> ]>
<!-- commentaire -->
<r xmlns="http://default/" xmlns:p="http://p/" a="1" p:b="&e;x&amp;&#65;&#x42;">
  <p:child xml:lang="fr">te<![CDATA[<x>]]>te &lt;</p:child>
  <empty/>
  <?pi data?>
</r>
"#;
        let root = parse(doc).unwrap();
        assert!(root.is("http://default/", "r"));
        assert_eq!(root.attr("", "a"), Some("1"));
        assert_eq!(root.attr("http://p/", "b"), Some("http://e/x&AB"));
        let child = root.child("http://p/", "child").unwrap();
        assert_eq!(child.attr(XML_NS, "lang"), Some("fr"));
        assert_eq!(child.text(), "te<x>te <");
        assert!(root.child("http://default/", "empty").unwrap().children.is_empty());
        assert_eq!(root.child_elements().count(), 2);
        assert_eq!(root.ns_decls.len(), 2);
    }

    /// Les colonnes comptent des caractères, et se suivent d'un élément au suivant sans
    /// être recomptées depuis le début de la ligne.
    #[test]
    fn positions_count_characters() {
        let root = parse("<r>é<a/>\n  ü<b/><c>\n</c> <d/></r>").unwrap();
        let positions: Vec<_> = root.child_elements().map(|e| (e.local.as_str(), e.line, e.column)).collect();
        assert_eq!(positions, [("a", 1, 5), ("b", 2, 4), ("c", 2, 8), ("d", 3, 6)]);
        // Une erreur après un long texte sur une ligne est située par la même mesure.
        let error = parse(&format!("<r>{}<a></b></r>", "é".repeat(1_000))).unwrap_err();
        assert!(error.to_string().contains("</b>"), "{error}");
    }

    #[test]
    fn rejects_malformed_documents() {
        for doc in [
            "",
            "<a>",
            "<a></b>",
            "<a b=1/>",
            "<a b='1' b='2'/>",
            "<p:a/>",
            "<a>&undefined;</a>",
            "<a/><b/>",
            "<a b='<'/>",
            "texte",
            "<a><!-- x </a>",
        ] {
            assert!(parse(doc).is_err(), "devrait être refusé : {doc}");
        }
    }

    #[test]
    fn bounded_parsing_filters_and_counts() {
        // Le filtre voit chaque élément terminé avec ses ancêtres, et peut le retirer.
        let doc = "<r><keep a='1'/><list><item>1</item><item>2</item><other/></list><item>3</item></r>";
        let mut seen = Vec::new();
        let mut filter = |ancestors: &[&str], element: Element| -> Result<Option<Element>, String> {
            if ancestors == ["r", "list"] && element.local == "item" {
                seen.push(element.text());
                return Ok(None);
            }
            Ok(Some(element))
        };
        let root = parse_bounded(doc, usize::MAX, Some(&mut filter)).unwrap();
        assert_eq!(seen, ["1", "2"]);
        let list = root.child("", "list").unwrap();
        assert_eq!(list.child_elements().map(|e| e.local.as_str()).collect::<Vec<_>>(), ["other"]);
        assert_eq!(root.child_elements().count(), 3, "l'élément <item> hors de <list> est conservé");
        // Une erreur du filtre est rapportée à la position de l'élément.
        let mut refuse = |_: &[&str], element: Element| -> Result<Option<Element>, String> {
            if element.local == "other" { Err("refusé".to_owned()) } else { Ok(Some(element)) }
        };
        let Err(BoundedError::Syntax(error)) = parse_bounded(doc, usize::MAX, Some(&mut refuse)) else { panic!() };
        assert!(error.to_string().contains("refusé"), "{error}");

        // Un espace de noms n'est tenu qu'une fois par déclaration : les éléments et les
        // attributs qui l'emploient le partagent. 2 000 éléments de 4 octets sous un
        // espace de noms de 100 Ko, qui demanderaient 200 Mo s'ils le recopiaient,
        // tiennent sous 1 Mo.
        let long = format!("http://e/{}", "a".repeat(100_000));
        let shared = format!("<r xmlns='{long}' xmlns:p='{long}'>{}</r>", "<x p:a='1'/>".repeat(2_000));
        let root = parse_bounded(&shared, 2 << 20, None).unwrap();
        assert_eq!(root.child_elements().count(), 2_000);
        assert!(root.child_elements().all(|child| *child.ns == *long && Arc::ptr_eq(&child.ns, &root.ns)));
        let first = &root.child_elements().next().unwrap().attributes[0];
        assert!(root.child_elements().all(|child| *child.attributes[0].ns == *long && Arc::ptr_eq(&child.attributes[0].ns, &first.ns)));
        // L'arbre reste borné : ces éléments de quelques octets en occupent des centaines.
        assert_eq!(parse_bounded(&shared, 600 << 10, None), Err(BoundedError::TooLarge));
        // Retirés au fil de l'eau par un filtre, ils ne comptent plus.
        let mut count = 0;
        let mut consume = |ancestors: &[&str], element: Element| -> Result<Option<Element>, String> {
            if ancestors.is_empty() {
                return Ok(Some(element));
            }
            count += 1;
            Ok(None)
        };
        assert!(parse_bounded(&shared, 600 << 10, Some(&mut consume)).is_ok());
        assert_eq!(count, 2_000);
        // Un document ordinaire tient sous une borne de quelques dizaines de fois sa taille.
        assert!(parse_bounded(doc, 64 * doc.len(), None).is_ok());
        assert_eq!(parse_bounded(doc, doc.len(), None), Err(BoundedError::TooLarge));
    }

    #[test]
    fn canonical_form() {
        let doc = r#"<r xmlns="http://d/" xmlns:a="http://a/" xmlns:unused="http://u/">
<a:x z="1" a:y="2" b="&lt;&#10;"><c/>t&amp;<!-- k --><?pi d?></a:x></r>"#;
        let root = parse(doc).unwrap();
        assert_eq!(
            canonicalize(&root.children[1..]),
            "<a:x xmlns:a=\"http://a/\" b=\"&lt;&#xA;\" z=\"1\" a:y=\"2\">\
             <c xmlns=\"http://d/\"></c>t&amp;<!-- k --><?pi d?></a:x>"
        );
        assert_eq!((root.line, root.column), (1, 1));
        let x = root.child("http://a/", "x").unwrap();
        assert_eq!((x.line, x.column), (2, 1));
    }

    #[test]
    fn escaping() {
        let mut out = String::new();
        escape_text(&mut out, "a<b>&c").unwrap();
        assert_eq!(out, "a&lt;b&gt;&amp;c");
        out.clear();
        escape_attribute(&mut out, "a\"<&\n").unwrap();
        assert_eq!(out, "a&quot;&lt;&amp;&#xA;");
        assert!(is_nc_name("abc-1.x"));
        assert!(!is_nc_name("1abc"));
        assert!(!is_nc_name("a:b"));
        assert!(!is_nc_name(""));
    }
}
