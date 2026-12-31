//! SPARQL 1.2 pour rusted-store.

#![forbid(unsafe_code)]

mod aggregate;
pub mod algebra;
pub mod entailment;
pub mod error;
pub mod eval;
pub mod exec;
mod expr;
pub mod hashes;
pub mod lexer;
pub mod parser;
mod path;
pub mod plan;
pub mod regex;
pub mod results;
pub mod update;

pub use algebra::{Complexity, Query, QueryDataset, QueryForm, Update};
pub use entailment::{
    Activity, Budget, Closure, ClosureCache, ClosureKey, Earlier, Entailment, EntailmentEngine, EntailmentOptions,
    OnInconsistent, ProofActivity,
};
pub use error::EvalError;
pub use eval::{ServiceError, ServiceHandler, ServiceResults};
pub use exec::{QueryOptions, evaluate_query, with_stack};
pub use parser::{QueryParseError, parse_query, parse_query_within, parse_update, parse_update_within};
pub use results::{
    CollectSink, GraphResultsWriter, QueryResults, ResultSink, ResultsFormat, ResultsReadError, ResultsWriter,
    read_json_results, read_json_results_within, read_tsv_results, read_xml_results, read_xml_results_within,
};
pub use rusted_io::SyntaxError;
pub use update::{GraphLoader, LoadError, LoadedDocument, UpdateOptions, evaluate_update};
