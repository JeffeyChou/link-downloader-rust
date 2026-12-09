#!/usr/bin/env python3
"""Run explicit-state model checking and all-input 64-bit SMT obligations.
Requires existing rustc/rustfmt and Z3. Never installs tools. Not a unit test suite.
"""
import ast
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
from predicates import GUARDS, ROOT, expression, rust_source


def run(command, **kwargs):
    return subprocess.run(command, text=True, capture_output=True, check=True, timeout=90, **kwargs).stdout.strip()


def smt(name, assertions, expected='unsat', body=None):
    args, source = GUARDS[name]
    declarations='\n'.join(f'(declare-const {n} {"Bool" if t=="bool" else "(_ BitVec 64)"})' for n,t in args)
    declarations+='\n(declare-const since (_ BitVec 64))\n'
    guard=body if body is not None else expression(ast.parse(source,mode='eval').body,False)
    text='(set-logic QF_BV)\n'+declarations+'\n(define-fun admitted () Bool '+guard+')\n'+assertions+'\n(check-sat)\n'
    answer=run(['z3','-in'],input=text)
    if answer!=expected:
        print(text,file=sys.stderr)
        print('Solver response: '+answer,file=sys.stderr)
        raise RuntimeError('SMT obligation failed (unknown is also failure)')
    return answer


def main():
    for tool in ['z3','rustc','rustfmt']:
        if not shutil.which(tool):
            raise RuntimeError(f'{tool} is required; install/configure it explicitly (no automatic installation)')
    source=ROOT/'crates/dl-core/src/safety.rs'
    if source.read_text()!=rust_source():
        raise RuntimeError('Generated guard drift; review predicates.py and explicitly regenerate')
    # Fail if production stops calling the checked guards before payload writes.
    transfer=(ROOT/'crates/dl-core/src/transfer.rs').read_text()
    assert transfer.count('crate::safety::chunk_allowed(')==1
    assert transfer.count('crate::safety::fresh_whole_allowed(')==1
    assert transfer.index('crate::safety::chunk_allowed(')<transfer.index('file.write_all(&chunk)')
    widened='(bvadd (bvadd ((_ zero_extend 2) start) ((_ zero_extend 2) done)) ((_ zero_extend 2) chunk))'
    max66='(_ bv18446744073709551615 66)'
    physical=f'(and (bvule {widened} {max66}) (bvule {widened} ((_ zero_extend 2) cap)) (or (not known) (bvule {widened} ((_ zero_extend 2) end))))'
    obligations={}
    obligations['chunk_sound_all_u64']=smt('chunk_allowed',f'(assert admitted)\n(assert (not {physical}))')
    obligations['chunk_complete_all_u64']=smt('chunk_allowed',f'(assert {physical})\n(assert (not admitted))')
    # Arithmetic evaluated after the first two short-circuit guards cannot wrap,
    # even for rejected chunks. The subtraction is safe after the first guard.
    prefix='(and (bvule done (bvsub (_ bv18446744073709551615 64) start)) (bvule chunk (bvsub (bvsub (_ bv18446744073709551615 64) start) done)))'
    obligations['short_circuit_addition_safe']=smt('chunk_allowed',f'(assert {prefix})\n(assert (bvugt {widened} {max66}))')
    obligations['checkpoint_addition_safe']=smt('chunk_allowed','(assert admitted)\n(assert (bvule since done))\n(assert (or (bvult (bvadd since chunk) since) (bvugt (bvadd since chunk) (bvadd done chunk))))')
    obligations['full_200_cannot_append']=smt('fresh_whole_allowed','(assert admitted)\n(assert (or (not (= done (_ bv0 64))) (not (= start (_ bv0 64)))))')
    obligations['full_200_is_known_whole_first_segment']=smt('fresh_whole_allowed','(assert admitted)\n(assert (or (not known) (not first) (not ok) (not (= end size))))')
    # Mutation controls must have counterexamples: without overflow guards an
    # apparently fitting write can overflow; without done==0 a 200 can append.
    weak='(and (bvule (bvadd (bvadd start done) chunk) cap) (or (not known) (bvule (bvadd (bvadd start done) chunk) end)))'
    negatives={
        'removed_overflow_checks':smt('chunk_allowed',f'(assert admitted)\n(assert (not {physical}))','sat',weak),
        'removed_retained_byte_check':smt('fresh_whole_allowed','(assert admitted)\n(assert (not (= done (_ bv0 64))))','sat','(and ok first known (= start (_ bv0 64)) (= end size))'),
    }
    binary=ROOT/'target/verification/control-check';binary.parent.mkdir(parents=True,exist_ok=True)
    run(['rustc','--edition=2024','-D','warnings',str(ROOT/'verification/control_check.rs'),'-o',str(binary)])
    try:
        model=json.loads(run([str(binary)]))
    except json.JSONDecodeError as error:
        raise RuntimeError('Invalid model-checker output; verification failed closed') from error
    paths=['crates/dl-cli/src/tui/control.rs','crates/dl-cli/src/tui.rs','crates/dl-core/src/safety.rs','crates/dl-core/src/transfer.rs','verification/predicates.py','verification/check.py','verification/control_check.rs']
    report={'status':'passed','solver':run(['z3','--version']),'control_model':model,'smt_obligations':obligations,'mutation_counterexamples':negatives,'sha256':{p:hashlib.sha256((ROOT/p).read_bytes()).hexdigest() for p in paths},'scope':'Production finite control reducer and generated transfer arithmetic/whole-200 guards. Not a proof of the complete downloader, UI wiring, DB/filesystem/network, providers, or decoder correctness.'}
    (ROOT/'verification/last-report.json').write_text(json.dumps(report,indent=2)+'\n')
    print(json.dumps(report,indent=2))


if __name__=='__main__':
    main()
