use std::io::{BufRead, Error};

use crate::aiger::{
    AigerHeader, LineReader, Literals, parse_symbol_table_and_comments, read_labels,
    resolve_labels_and_latches,
};
use crate::graph::{AigBuilder, AigGraph, LatchInit, NodeId, SymbolTable};

pub fn parse_ascii_aiger_into_graph(
    header: AigerHeader,
    reader: &mut impl BufRead,
    pre_optimize: bool,
) -> Result<(AigGraph, SymbolTable, String), Error> {
    let mut graph = AigBuilder::new();
    let mut literals = Literals::new(header.max_var);
    let mut line_reader = LineReader::new(reader);

    for _ in 0..header.num_inputs {
        let input_lit = line_reader.read_int()?.expect("malformed input line");

        let input_id: NodeId = graph.add_input();
        literals.add(input_lit, input_id);
    }

    let mut latch_inputs: Vec<(NodeId, usize)> = Vec::with_capacity(header.num_latches);

    // note: we add Nodeid::FALSE because latches may
    // contain nodes that are not defined yet (ex. AND nodes),
    // so we put them in the graph but save them in a hashmap for later
    for _ in 0..header.num_latches {
        let [latch_lit, latch_input_lit] = line_reader.read_ints()?.expect("malformed latch line");

        let init = line_reader.parse_int();
        let init = match init {
            None | Some(0) => LatchInit::Zero,
            Some(1) => LatchInit::One,
            Some(_) => LatchInit::DontCare,
        };
        let latch_id = graph.add_latch(NodeId::FALSE, init);
        literals.add(latch_lit, latch_id);
        latch_inputs.push((latch_id, latch_input_lit));
    }

    let (label_lits, justice_lens) = read_labels(&mut line_reader, &header)?;

    for _ in 0..header.num_and_gates {
        let [lhs_lit, rhs0_lit, rhs1_lit] = line_reader.read_ints()?.expect("malformed and line");

        let left: NodeId = literals.get(rhs0_lit);
        let right: NodeId = literals.get(rhs1_lit);

        let and_id: NodeId = if pre_optimize {
            graph.add_and_optimized(left, right)
        } else {
            graph.add_and_raw(left, right)
        };

        literals.add(lhs_lit, and_id);
    }

    resolve_labels_and_latches(
        label_lits,
        justice_lens,
        latch_inputs,
        &header,
        &mut graph,
        &literals,
    );

    // optional symbol table
    let (st, comments) = parse_symbol_table_and_comments(&mut line_reader)?;
    Ok((graph.build(), st, comments))
}

#[cfg(test)]
mod tests {
    use crate::aiger::run_parser_with_options;
    use crate::graph::{NodeId, Value};

    #[test]
    fn justice_properties_preserve_all_members() {
        let circuit = b"aag 0 0 0 0 0 0 0 2\n2\n3\n0\n0\n1\n0\n1\n";
        let (graph, _, _) = run_parser_with_options(&mut circuit.as_slice(), false).unwrap();

        assert_eq!(graph.justice().len(), 2);
        assert_eq!(graph.justice()[0], &[NodeId::FALSE, NodeId::FALSE]);
        assert_eq!(
            graph.justice()[1],
            &[NodeId::TRUE, NodeId::FALSE, NodeId::TRUE]
        );
    }

    fn do_test_latch_init(circuit: &[u8]) {
        let (graph, _, _) =
            run_parser_with_options(&mut std::io::Cursor::new(circuit), false).unwrap();

        // simulate for 2 cycles
        let inputs = [vec![], vec![]];
        let trace = graph.simulate(inputs.as_slice());

        // 1 -> 0
        assert_eq!(trace[0].outputs[0], Value::MAX);
        assert_eq!(trace[1].outputs[0], 0);
    }

    #[test]
    fn test_latch_init_ascii() {
        // latch starts at one and is updated to 0 in the next cycle
        let circuit = b"aag 1 0 1 1 0\n2 0 1\n2\n";
        do_test_latch_init(circuit);
    }

    #[test]
    fn test_latch_init_binary() {
        // latch starts at one and is updated to 0 in the next cycle
        let circuit = b"aig 1 0 1 1 0\n0 1\n2\n";
        do_test_latch_init(circuit);
    }
}
