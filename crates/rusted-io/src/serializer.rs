//! Sérialisation des quads : N-Triples, N-Quads, Turtle et TriG.
//!
//! Les écrivains travaillent en flux : ils regroupent les quads consécutifs de même
//! graphe, de même sujet et de même prédicat, sans jamais mémoriser le jeu de données.

use crate::RdfFormat;
use crate::chars::{is_pn_chars, is_pn_chars_base, is_pn_chars_u};
use rusted_model::vocab::{rdf, xsd};
use rusted_model::{GraphName, Literal, NamedNode, Quad, Subject, Term, write_escaped_iri};
use std::fmt::Write as _;
use std::io::{self, Write};

/// Écrivain de quads en flux pour l'un des formats pris en charge en écriture.
pub struct QuadWriter<W: Write> {
    out: W,
    format: RdfFormat,
    prefixes: Vec<(String, String)>,
    header_written: bool,
    graph: GraphName,
    subject: Option<Subject>,
    predicate: Option<NamedNode>,
    buffer: String,
}

fn is_safe_local(local: &str) -> bool {
    let mut chars = local.chars();
    match chars.next() {
        None => return true,
        Some(c) if is_pn_chars_u(c) || c.is_ascii_digit() => {}
        Some(_) => return false,
    }
    chars.all(is_pn_chars)
}

fn is_safe_prefix(prefix: &str) -> bool {
    let mut chars = prefix.chars();
    match chars.next() {
        None => true,
        Some(c) if is_pn_chars_base(c) => chars.all(is_pn_chars),
        Some(_) => false,
    }
}

fn matches_number(s: &str, datatype: &str) -> bool {
    let b = s.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let int_start = i;
    while b.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    let int_digits = i - int_start;
    match datatype {
        xsd::INTEGER => int_digits > 0 && i == b.len(),
        xsd::DECIMAL => {
            if b.get(i) != Some(&b'.') {
                return false;
            }
            let frac_start = i + 1;
            i = frac_start;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            i > frac_start && i == b.len()
        }
        _ => {
            let mut frac_digits = 0;
            if b.get(i) == Some(&b'.') {
                let frac_start = i + 1;
                i = frac_start;
                while b.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                frac_digits = i - frac_start;
            }
            if int_digits + frac_digits == 0 || !matches!(b.get(i), Some(b'e' | b'E')) {
                return false;
            }
            i += 1;
            if matches!(b.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            let exp_start = i;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            i > exp_start && i == b.len()
        }
    }
}

impl<W: Write> QuadWriter<W> {
    /// Crée un écrivain. `prefixes` (préfixe, espace de noms) n'est utilisé que pour
    /// Turtle et TriG.
    pub fn new(out: W, format: RdfFormat, prefixes: &[(String, String)]) -> Self {
        let mut prefixes: Vec<(String, String)> = prefixes
            .iter()
            .filter(|(p, ns)| is_safe_prefix(p) && !ns.is_empty())
            .cloned()
            .collect();
        // Les espaces de noms les plus longs d'abord : la correspondance la plus précise gagne.
        prefixes.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
        Self {
            out,
            format,
            prefixes,
            header_written: false,
            graph: GraphName::DefaultGraph,
            subject: None,
            predicate: None,
            buffer: String::new(),
        }
    }

    fn pretty(&self) -> bool {
        matches!(self.format, RdfFormat::Turtle | RdfFormat::TriG)
    }

    fn push_iri(&self, out: &mut String, iri: &str) {
        for (prefix, namespace) in &self.prefixes {
            if let Some(local) = iri.strip_prefix(namespace.as_str()) {
                if is_safe_local(local) {
                    out.push_str(prefix);
                    out.push(':');
                    out.push_str(local);
                    return;
                }
            }
        }
        out.push('<');
        let _ = write_escaped_iri(out, iri);
        out.push('>');
    }

    fn push_literal(&self, out: &mut String, literal: &Literal) {
        let datatype = literal.datatype();
        let value = literal.value();
        let bare = match datatype {
            xsd::BOOLEAN => value == "true" || value == "false",
            xsd::INTEGER | xsd::DECIMAL | xsd::DOUBLE => matches_number(value, datatype),
            _ => false,
        };
        if bare {
            out.push_str(value);
            return;
        }
        out.push('"');
        let _ = rusted_model::write_escaped_string(out, value);
        out.push('"');
        if let Some(language) = literal.language() {
            out.push('@');
            out.push_str(language);
            if let Some(direction) = literal.direction() {
                out.push_str("--");
                out.push_str(direction.as_str());
            }
        } else if !literal.is_simple() {
            out.push_str("^^");
            self.push_iri(out, datatype);
        }
    }

    fn push_term(&self, out: &mut String, term: &Term) {
        match term {
            Term::NamedNode(n) => self.push_iri(out, n.as_str()),
            Term::BlankNode(b) => {
                let _ = write!(out, "{b}");
            }
            Term::Literal(l) => self.push_literal(out, l),
            Term::Triple(t) => {
                out.push_str("<<( ");
                self.push_subject(out, &t.subject);
                out.push(' ');
                self.push_iri(out, t.predicate.as_str());
                out.push(' ');
                self.push_term(out, &t.object);
                out.push_str(" )>>");
            }
        }
    }

    fn push_subject(&self, out: &mut String, subject: &Subject) {
        match subject {
            Subject::NamedNode(n) => self.push_iri(out, n.as_str()),
            Subject::BlankNode(b) => {
                let _ = write!(out, "{b}");
            }
        }
    }

    fn write_header(&mut self) -> io::Result<()> {
        if self.header_written {
            return Ok(());
        }
        self.header_written = true;
        if self.pretty() && !self.prefixes.is_empty() {
            let mut sorted: Vec<&(String, String)> = self.prefixes.iter().collect();
            sorted.sort();
            for (prefix, namespace) in sorted {
                let mut line = format!("@prefix {prefix}: <");
                let _ = write_escaped_iri(&mut line, namespace);
                line.push_str("> .\n");
                self.out.write_all(line.as_bytes())?;
            }
            self.out.write_all(b"\n")?;
        }
        Ok(())
    }

    fn close_subject(&mut self) -> io::Result<()> {
        if self.subject.take().is_some() {
            self.out.write_all(b" .\n")?;
        }
        self.predicate = None;
        Ok(())
    }

    fn close_graph(&mut self) -> io::Result<()> {
        self.close_subject()?;
        if !self.graph.is_default_graph() {
            self.out.write_all(b"}\n")?;
        }
        self.graph = GraphName::DefaultGraph;
        Ok(())
    }

    /// Écrit un quad. En N-Triples et en Turtle, le graphe est ignoré.
    pub fn write_quad(&mut self, quad: &Quad) -> io::Result<()> {
        match self.format {
            RdfFormat::NQuads => return writeln!(self.out, "{quad}"),
            RdfFormat::NTriples | RdfFormat::RdfXml => {
                return writeln!(self.out, "{} {} {} .", quad.subject, quad.predicate, quad.object);
            }
            RdfFormat::Turtle | RdfFormat::TriG => {}
        }
        self.write_header()?;
        let trig = self.format == RdfFormat::TriG;
        if trig && quad.graph_name != self.graph {
            self.close_graph()?;
            if !quad.graph_name.is_default_graph() {
                let mut line = String::new();
                match &quad.graph_name {
                    GraphName::NamedNode(n) => self.push_iri(&mut line, n.as_str()),
                    GraphName::BlankNode(b) => {
                        let _ = write!(line, "{b}");
                    }
                    GraphName::DefaultGraph => {}
                }
                line.push_str(" {\n");
                self.out.write_all(line.as_bytes())?;
                self.graph = quad.graph_name.clone();
            }
        }
        let indent = if trig && !self.graph.is_default_graph() { "    " } else { "" };
        let mut buffer = std::mem::take(&mut self.buffer);
        buffer.clear();
        if self.subject.as_ref() == Some(&quad.subject) {
            if self.predicate.as_ref() == Some(&quad.predicate) {
                buffer.push_str(" ,\n");
                buffer.push_str(indent);
                buffer.push_str("        ");
            } else {
                buffer.push_str(" ;\n");
                buffer.push_str(indent);
                buffer.push_str("    ");
                self.push_predicate(&mut buffer, &quad.predicate);
                buffer.push(' ');
                self.predicate = Some(quad.predicate.clone());
            }
        } else {
            if self.subject.is_some() {
                buffer.push_str(" .\n");
            }
            buffer.push_str(indent);
            self.push_subject(&mut buffer, &quad.subject);
            buffer.push(' ');
            self.push_predicate(&mut buffer, &quad.predicate);
            buffer.push(' ');
            self.subject = Some(quad.subject.clone());
            self.predicate = Some(quad.predicate.clone());
        }
        self.push_term(&mut buffer, &quad.object);
        let result = self.out.write_all(buffer.as_bytes());
        self.buffer = buffer;
        result
    }

    fn push_predicate(&self, out: &mut String, predicate: &NamedNode) {
        if predicate.as_str() == rdf::TYPE {
            out.push('a');
        } else {
            self.push_iri(out, predicate.as_str());
        }
    }

    /// Termine le document et rend le flux sous-jacent.
    pub fn finish(mut self) -> io::Result<W> {
        if self.pretty() {
            self.write_header()?;
            self.close_graph()?;
        }
        self.out.flush()?;
        Ok(self.out)
    }
}

/// Sérialise des quads en mémoire dans le format demandé.
pub fn to_string<'a>(
    format: RdfFormat,
    quads: impl IntoIterator<Item = &'a Quad>,
    prefixes: &[(String, String)],
) -> String {
    let mut writer = QuadWriter::new(Vec::new(), format, prefixes);
    for quad in quads {
        writer.write_quad(quad).expect("écriture en mémoire");
    }
    let bytes = writer.finish().expect("écriture en mémoire");
    String::from_utf8(bytes).expect("sortie UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_to_vec;

    const DOC: &str = r#"
        @prefix ex: <http://e/> .
        @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
        ex:s a ex:C ; ex:p 1, 2.5, 3e0, true, "x"@en, "y"^^ex:dt, "01"^^xsd:integer, "z\n"@ar--rtl ;
             ex:q <http://other/a b>, ex:a.b, _:b1, <<( ex:a ex:b "c" )>> .
        ex:g1 { ex:s ex:p ex:o1 . _:b1 ex:p "in graph" }
        _:g2 { ex:s ex:p ex:o2 }
    "#;

    #[test]
    fn round_trips() {
        let quads = parse_to_vec(RdfFormat::TriG, &DOC.replace("a b", "a%20b"), None).unwrap();
        let prefixes = vec![
            ("ex".to_owned(), "http://e/".to_owned()),
            ("xsd".to_owned(), xsd::NS.to_owned()),
        ];
        for format in [RdfFormat::NQuads, RdfFormat::TriG] {
            let text = to_string(format, &quads, &prefixes);
            let again = parse_to_vec(format, &text, None)
                .unwrap_or_else(|e| panic!("{format:?} : {e}\n{text}"));
            assert_eq!(again, quads, "aller-retour {format:?}\n{text}");
        }
        let triples: Vec<Quad> =
            quads.iter().filter(|q| q.graph_name.is_default_graph()).cloned().collect();
        for format in [RdfFormat::NTriples, RdfFormat::Turtle] {
            let text = to_string(format, &triples, &prefixes);
            let again = parse_to_vec(format, &text, None)
                .unwrap_or_else(|e| panic!("{format:?} : {e}\n{text}"));
            assert_eq!(again, triples, "aller-retour {format:?}\n{text}");
        }
    }

    #[test]
    fn turtle_layout() {
        let quads =
            parse_to_vec(RdfFormat::Turtle, "@prefix ex: <http://e/> . ex:s a ex:C ; ex:p 1 , 2 .", None)
                .unwrap();
        let text = to_string(RdfFormat::Turtle, &quads, &[("ex".to_owned(), "http://e/".to_owned())]);
        assert_eq!(
            text,
            "@prefix ex: <http://e/> .\n\nex:s a ex:C ;\n    ex:p 1 ,\n        2 .\n"
        );
    }
}
