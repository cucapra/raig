//! AIGER parsing support.
//!
//! Use [`run_parser_with_options`] to parse ASCII `.aag` or binary `.aig`
//! input from any [`BufRead`] source into an [`AigGraph`].
//!
//! ```
//! use raig::aiger::run_parser_with_options;
//! use raig::graph::Value;
//! use std::io::BufReader;
//!
//! let aiger = b"aag 1 1 0 1 0\n2\n2\n";
//! let mut reader = BufReader::new(&aiger[..]);
//! let (graph, _, _) = run_parser_with_options(&mut reader, true)?;
//!
//! let inputs = vec![vec![Value::MAX]];
//! let trace = graph.simulate(inputs.as_slice());
//! assert_eq!(trace[0].outputs[0], Value::MAX);
//! # Ok::<(), std::io::Error>(())
//! ```

use std::io::{self, BufRead, Error};

mod ascii_parser;
mod binary_parser;
mod serializer;

use crate::graph::{AigBuilder, AigGraph, NodeId, SymbolKind, SymbolTable};
use ascii_parser::parse_ascii_aiger_into_graph;
use binary_parser::parse_binary_aiger_into_graph;

pub use serializer::*;

/// Parsed metadata from an AIGER header line.
#[derive(Debug)]
pub struct AigerHeader {
    /// ASCII AIGER (`aag`) or binary AIGER (`aig`).
    pub mode: AigerMode,

    /// Maximum variable index (`M` in the AIGER header).
    pub max_var: usize,

    /// Number of primary inputs.
    pub num_inputs: usize,

    /// Number of latches.
    pub num_latches: usize,

    /// Number of primary outputs.
    pub num_outputs: usize,

    /// Number of AND gates.
    pub num_and_gates: usize,

    /// Number of bad-state properties from the AIGER 1.9 extension.
    pub num_bad_states: usize,

    /// Number of invariant constraints from the AIGER 1.9 extension.
    pub num_invariants: usize,

    /// Number of justice properties from the AIGER 1.9 extension.
    pub num_justice: usize,

    /// Number of fairness constraints from the AIGER 1.9 extension.
    pub num_fairness: usize,
}

#[derive(Debug, Copy, Clone, Ord, PartialOrd, Eq, PartialEq)]
pub enum AigerMode {
    /// `.aag`
    Ascii,
    /// `.aig`
    Binary,
}

impl AigerMode {
    pub const fn ext(&self) -> &'static str {
        match self {
            AigerMode::Ascii => "aag",
            AigerMode::Binary => "aig",
        }
    }
}

impl AigerHeader {
    /// Returns the total number of outputs, bad_states, and invariants
    pub fn num_labels(&self) -> usize {
        self.num_outputs + self.num_bad_states + self.num_invariants
    }
}

/// Parse an AIGER stream into an [`AigGraph`].
///
/// The parser accepts ASCII AIGER (`aag`) and binary AIGER (`aig`) input. When
/// `pre_optimize` is `true`, common Boolean identities are simplified while the
/// graph is constructed.
pub fn run_parser_with_options(
    reader: &mut impl BufRead,
    pre_optimize: bool,
) -> io::Result<(AigGraph, SymbolTable, String)> {
    let header: AigerHeader = verify_aiger_header(reader)?;
    match header.mode {
        AigerMode::Ascii => parse_ascii_aiger_into_graph(header, reader, pre_optimize),
        AigerMode::Binary => parse_binary_aiger_into_graph(header, reader, pre_optimize),
    }
}

/// Parse an optional AIGER header field, which defaults to zero.
fn parse_optional_field(parser: &mut LineParser) -> usize {
    let val = parser.parse_int().unwrap_or(0);
    parser.skip_whitespace();
    val
}

/// Read and validate an AIGER header.
///
/// This consumes only the header line. It panics if the header is malformed or
/// violates the basic AIGER size constraints.
pub fn verify_aiger_header(reader: &mut impl BufRead) -> Result<AigerHeader, Error> {
    let mut parser = LineParser::default();
    parser.read_line(reader)?;
    let tag = parser.parse_word();
    let mode = match tag {
        b"aag" => AigerMode::Ascii,
        b"aig" => AigerMode::Binary,
        _ => panic!("Invalid tag, must be either 'aag' or 'aig'"),
    };
    debug_assert_eq!(mode.ext().as_bytes(), tag);

    // The basic header fields.
    let [max_var, num_inputs, num_latches, num_outputs, num_and_gates] = parser
        .parse_ints()
        .expect("Header must have format: aag/aig M I L O A [B C J F]");
    parser.skip_whitespace();

    // The extension header fields. The AIGER 1.9 spec says that all these
    // fields are optional; omitting them is equivalent to setting them to 0.
    let num_bad_states = parse_optional_field(&mut parser);
    let num_invariants = parse_optional_field(&mut parser);
    let num_justice = parse_optional_field(&mut parser);
    let num_fairness = parse_optional_field(&mut parser);

    assert!(parser.rest().is_empty(), "extra data on header line");

    let expected_max_var: usize = num_inputs + num_latches + num_and_gates;

    if max_var < expected_max_var {
        panic!(
            "ASCII AIGER requires M >= I + L + A, Binary requires M = I + L + A, got M={} and I+L+A={}",
            max_var, expected_max_var
        )
    }

    if max_var != expected_max_var && mode == AigerMode::Binary {
        panic!(
            "Binary AIGER requires M = I + L + A, got M={} and I+L+A={}",
            max_var, expected_max_var
        );
    }

    Ok(AigerHeader {
        mode,
        max_var,
        num_inputs,
        num_latches,
        num_outputs,
        num_and_gates,
        num_bad_states,
        num_invariants,
        num_justice,
        num_fairness,
    })
}

fn read_labels<R: BufRead>(
    reader: &mut LineReader<R>,
    header: &AigerHeader,
) -> std::io::Result<(Vec<usize>, Vec<usize>)> {
    let mut label_lits = Vec::with_capacity(header.num_labels());
    for _ in 0..header.num_labels() {
        label_lits.push(reader.read_int()?.expect("malformed label literal"));
    }

    let mut justice_lens = Vec::with_capacity(header.num_justice);
    for _ in 0..header.num_justice {
        justice_lens.push(reader.read_int()?.expect("malformed justice size"));
    }
    for &len in &justice_lens {
        if len == 0 {
            continue;
        }
        let mut lits = reader.read_ints_to_vec()?;
        debug_assert_eq!(len, lits.len());
        label_lits.append(&mut lits);
    }
    for _ in 0..header.num_fairness {
        label_lits.push(reader.read_int()?.expect("malformed fairness literal"));
    }
    Ok((label_lits, justice_lens))
}

fn resolve_labels_and_latches(
    mut label_lits: Vec<usize>,
    justice_lens: Vec<usize>,
    latch_inputs: Vec<(NodeId, usize)>,
    header: &AigerHeader,
    graph: &mut AigBuilder,
    literals: &Literals,
) {
    for (latch_id, latch_input_lit) in latch_inputs {
        let latch_input_id: NodeId = literals.get(latch_input_lit);
        graph.node(latch_id).set_latch_input(latch_input_id);
    }

    // resolve labels
    label_lits.reverse();
    for _ in 0..header.num_outputs {
        graph.add_output(literals.get(label_lits.pop().unwrap()));
    }
    for _ in 0..header.num_bad_states {
        graph.add_bad_state(literals.get(label_lits.pop().unwrap()));
    }
    for _ in 0..header.num_invariants {
        graph.add_invariant(literals.get(label_lits.pop().unwrap()));
    }
    debug_assert_eq!(justice_lens.len(), header.num_justice);
    for len in justice_lens {
        let sources = (0..len)
            .map(|_| literals.get(label_lits.pop().unwrap()))
            .collect();
        graph.add_justice(sources);
    }
    for _ in 0..header.num_fairness {
        graph.add_fairness(literals.get(label_lits.pop().unwrap()));
    }
    debug_assert!(label_lits.is_empty());
}

/// A mapping from AIGER literal indices to our internal `NodeId`s.
#[derive(Default)]
struct Literals(Vec<NodeId>);

impl Literals {
    fn new(max_var: usize) -> Self {
        // We store one entry per *variable*: i.e., one entry in this mapping
        // covers both the regular and inverted literals corresponding to the
        // same node.
        let mut map = vec![NodeId::NONE; max_var + 1];
        map[0] = NodeId::FALSE;
        Self(map)
    }

    /// Split a literal into a variable index and an inverted flag.
    fn split(literal: usize) -> (usize, bool) {
        (literal >> 1, literal & 1 == 1)
    }

    /// Record that a given AIGER literal corresponds to a given fresh `NodeID`.
    fn add(&mut self, literal: usize, id: NodeId) {
        let (var_idx, inverted) = Self::split(literal);
        self.0[var_idx] = if inverted { id.invert() } else { id };
    }

    /// Get the `NodeID` corresponding to a given AIGER literal.
    ///
    /// Panic if the literal is not present.
    fn get(&self, literal: usize) -> NodeId {
        let (var_idx, inverted) = Self::split(literal);
        match self.0[var_idx] {
            NodeId::NONE => panic!("Unknown aiger literal: {}", literal),
            regular_node => {
                if inverted {
                    regular_node.invert()
                } else {
                    regular_node
                }
            }
        }
    }
}

/// A low-level parser for integers and words in a single ASCII line.
#[derive(Default)]
pub struct LineParser {
    /// The line buffer being parsed.
    pub buf: Vec<u8>,

    /// The current byte position in `buf`.
    pub pos: usize,
}

impl LineParser {
    /// Create a parser from an existing line buffer.
    pub fn new(buf: Vec<u8>) -> Self {
        Self { buf, pos: 0 }
    }

    /// Empty the line buffer.
    pub fn clear(&mut self) {
        self.buf.clear();
        self.pos = 0;
    }

    /// Get all the data remaining in the line buffer.
    pub fn rest(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    /// Read a line from a text-file stream. Return a flag indicating EOF.
    pub fn read_line<R: BufRead>(&mut self, reader: &mut R) -> std::io::Result<bool> {
        self.clear();
        reader.read_until(b'\n', &mut self.buf)?;
        Ok(self.buf.is_empty())
    }

    fn peek(&self) -> Option<u8> {
        self.buf.get(self.pos).copied()
    }

    fn skip(&mut self) {
        debug_assert!(self.pos < self.buf.len());
        self.pos += 1;
    }

    fn pop_if(&mut self, pred: impl Fn(u8) -> bool) -> Option<u8> {
        if let Some(byte) = self.peek()
            && pred(byte)
        {
            self.skip();
            Some(byte)
        } else {
            None
        }
    }

    /// Consume a single ASCII integer from the current point in the line buffer.
    pub fn parse_int(&mut self) -> Option<usize> {
        let mut out: Option<usize> = None;

        while let Some(byte) = self.pop_if(|b| b.is_ascii_digit()) {
            let value = byte - b'0';
            out = Some(match out {
                Some(old) => old * 10 + (value as usize),
                None => value as usize,
            });
        }

        out
    }

    /// Advance the line buffer to consume a sequence of ASCII whitespace.
    pub fn skip_whitespace(&mut self) {
        while self.pop_if(|b| b.is_ascii_whitespace()).is_some() {}
    }

    /// Consume a sequence of whitespace-separated integers.
    pub fn parse_ints<const N: usize>(&mut self) -> Option<[usize; N]> {
        // Sadly, `std::array::try_from_fn` is unstable. We fake it by setting a
        // flag on parsing errors and, on failure, wastefully continuing to
        // construct an array that we will eventually throw away.
        let mut failed = false;
        let arr = std::array::from_fn(|_| {
            self.skip_whitespace();
            match self.parse_int() {
                Some(i) => i,
                None => {
                    failed = true;
                    0
                }
            }
        });
        if failed { None } else { Some(arr) }
    }

    pub fn parse_ints_to_vec(&mut self) -> Vec<usize> {
        let mut out = vec![];
        self.skip_whitespace();
        while let Some(i) = self.parse_int() {
            out.push(i);
            self.skip_whitespace();
        }
        out
    }

    /// Consume a sequence of non-whitespace bytes.
    pub fn parse_word(&mut self) -> &[u8] {
        let start_pos = self.pos;
        while self.pop_if(|b| !b.is_ascii_whitespace()).is_some() {}
        &self.buf[start_pos..self.pos]
    }
}

/// A utility for reading integers from lines in a text stream.
///
/// This wraps `LineReader` in utilities for consuming lines directly from a
/// `BufRead` stream.
struct LineReader<'a, R: BufRead> {
    reader: &'a mut R,
    parser: LineParser,
}

impl<'a, R: BufRead> LineReader<'a, R> {
    fn new(reader: &'a mut R) -> Self {
        LineReader {
            reader,
            parser: LineParser::default(),
        }
    }

    /// Read a line containing a single integer.
    fn read_int(&mut self) -> std::io::Result<Option<usize>> {
        self.parser.read_line(self.reader)?;
        Ok(self.parser.parse_int())
    }

    /// Returns one more integer if it exists on current line.
    fn parse_int(&mut self) -> Option<usize> {
        self.parser.skip_whitespace();
        self.parser.parse_int()
    }

    /// Read a line containing a whitespace-separated list of integers.
    fn read_ints<const N: usize>(&mut self) -> std::io::Result<Option<[usize; N]>> {
        self.parser.read_line(self.reader)?;
        Ok(self.parser.parse_ints())
    }

    fn read_ints_to_vec(&mut self) -> std::io::Result<Vec<usize>> {
        self.parser.read_line(self.reader)?;
        Ok(self.parser.parse_ints_to_vec())
    }
}

fn parse_symbol_table_and_comments<R: BufRead>(
    reader: &mut LineReader<R>,
) -> Result<(SymbolTable, String), Error> {
    let st = parse_symbol_table(reader)?;
    let mut comments = "".to_string();
    if !reader.parser.rest().is_empty() && reader.parser.rest().trim_ascii() == b"c" {
        reader.reader.read_to_string(&mut comments)?;
    }
    Ok((st, comments))
}

fn parse_symbol_table<R: BufRead>(reader: &mut LineReader<R>) -> Result<SymbolTable, Error> {
    reader.parser.clear();
    let mut st = SymbolTable::default();
    reader.parser.read_line(reader.reader)?;
    // Leave the comment separator untouched for parse_symbol_table_and_comments.
    // A constraint symbol starts with `c` too, but includes an index (e.g. `c0`).
    while reader.parser.rest().trim_ascii() != b"c"
        && let Some(kind) = reader.parser.pop_if(SymbolKind::is_tag)
    {
        let index = reader.parser.parse_int().expect("expected an index");
        reader.parser.skip_whitespace();
        let name = std::str::from_utf8(reader.parser.rest())
            .expect("expected valid utf-8")
            .trim_ascii();
        let kind = SymbolKind::from_tag(kind).unwrap();
        st.name_symbol(kind, index, name);
        reader.parser.read_line(reader.reader)?;
    }
    Ok(st)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment_test_circuits() -> [&'static str; 2] {
        ["aag 1 1 0 1 0 0 1\n2\n2\n2\n", "aig 1 1 0 1 0 0 1\n2\n2\n"]
    }

    #[test]
    fn comments_after_symbols() {
        let comments = "This circuit was generated by ABC.\nAdditional notes go here.\n\ni0 this is a comment, not a symbol\nc\nUnicode: λ";
        for circuit in comment_test_circuits() {
            for pre_optimize in [false, true] {
                let aiger = format!(
                    "{circuit}i0 input_name\no0 output_name\nc0 constraint_name\nc\n{comments}"
                );
                let (graph, symbols, parsed_comments) =
                    run_parser_with_options(&mut aiger.as_bytes(), pre_optimize).unwrap();

                assert_eq!(symbols.input(0), Some("input_name"));
                assert_eq!(symbols.output(0), Some("output_name"));
                assert_eq!(symbols.constraint(0), Some("constraint_name"));
                assert_eq!(parsed_comments, comments);

                let inputs = vec![vec![0], vec![crate::graph::Value::MAX]];
                let trace = graph.simulate(inputs.as_slice());
                assert_eq!(trace[0].outputs[0], 0);
                assert_eq!(trace[1].outputs[0], crate::graph::Value::MAX);
            }
        }
    }

    #[test]
    fn comments_without_symbols() {
        for circuit in comment_test_circuits() {
            for (suffix, expected_comments) in [
                ("", ""),
                ("c", ""),
                ("c\n", ""),
                (
                    "c\nGenerated by ABC.\nAdditional notes.\n",
                    "Generated by ABC.\nAdditional notes.\n",
                ),
                (
                    "c\r\n\r\n  Preserve whitespace.\r\n",
                    "\r\n  Preserve whitespace.\r\n",
                ),
            ] {
                let aiger = format!("{circuit}{suffix}");
                let (_, symbols, comments) =
                    run_parser_with_options(&mut aiger.as_bytes(), false).unwrap();
                assert_eq!(symbols.symbols().count(), 0);
                assert_eq!(comments, expected_comments);
            }
        }
    }

    #[test]
    fn constraint_symbols_without_comments() {
        for circuit in comment_test_circuits() {
            let aiger = format!("{circuit}i0 input_name\nc0 constraint_name\n");
            let (_, symbols, comments) =
                run_parser_with_options(&mut aiger.as_bytes(), false).unwrap();
            assert_eq!(symbols.input(0), Some("input_name"));
            assert_eq!(symbols.constraint(0), Some("constraint_name"));
            assert!(comments.is_empty());
        }
    }

    #[test]
    fn just_int() {
        let mut parser = LineParser::new("42".as_bytes().to_vec());
        assert_eq!(parser.parse_int(), Some(42));
        assert!(parser.rest().is_empty());
    }

    #[test]
    fn int_with_stuff() {
        let mut parser = LineParser::new("42x".as_bytes().to_vec());
        assert_eq!(parser.parse_int(), Some(42));
        assert_eq!(parser.rest().len(), 1);
    }

    #[test]
    fn two_ints() {
        let mut parser = LineParser::new("42 27 x".as_bytes().to_vec());
        assert_eq!(parser.parse_ints(), Some([42, 27]));
        assert_eq!(parser.rest().len(), 2);
    }
}
