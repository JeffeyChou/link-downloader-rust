#!/usr/bin/env python3
"""Run all-input 64-bit SMT obligations for the transfer guards.
Requires existing rustfmt and Z3. Never installs tools. Not a unit test suite.
"""
import ast
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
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
    if not __debug__:
        raise RuntimeError('Verification requires Python assertions enabled')
    for tool in ['z3','rustc','rustfmt']:
        if not shutil.which(tool):
            raise RuntimeError(f'{tool} is required; install/configure it explicitly (no automatic installation)')
    source=ROOT/'crates/dl-core/src/safety.rs'
    if source.read_text()!=rust_source():
        raise RuntimeError('Generated guard drift; review predicates.py and explicitly regenerate')
    with tempfile.TemporaryDirectory() as build:
        run(['rustc', '--edition=2024', '--crate-type=lib', '--out-dir', build, str(source)])
    # Fail if production stops calling the checked guards before payload writes.
    transfer=(ROOT/'crates/dl-core/src/transfer.rs').read_text()
    assert transfer.count('crate::safety::chunk_allowed(')==1
    assert transfer.count('crate::safety::fresh_whole_allowed(')==1
    assert transfer.index('crate::safety::chunk_allowed(')<transfer.index('file.write_all(&chunk)')
    widened='(bvadd (bvadd ((_ zero_extend 2) start) ((_ zero_extend 2) done)) ((_ zero_extend 2) chunk))'
    max66='(_ bv18446744073709551615 66)'
    physical=f'(and (bvule {widened} {max66}) (bvule {widened} ((_ zero_extend 2) cap)) (or (not known) (bvule {widened} ((_ zero_extend 2) end))))'
    obligations={}
    installer=(ROOT/'crates/dl-cli/src/installer.rs').read_text()
    assert installer.count('dl_core::package_allowed(')==2
    assert installer.index('dl_core::package_allowed(')<installer.index('Ok(tmp)')
    assert installer.rindex('dl_core::package_allowed(')<installer.index('tmp.persist_noclobber(')
    obligations['package_requires_digest_and_nonempty_bounded_size']=smt('package_allowed',
        '(assert admitted) (assert (or (not verified) (= size (_ bv0 64)) (bvugt size (_ bv268435456 64))))')
    limits=(ROOT/'crates/dl-core/src/pan/concurrency.rs').read_text()
    assert limits.count('crate::safety::upstream_admit(')==1
    assert limits.index('let cancelled = cancel.is_cancelled()') < limits.index('crate::safety::upstream_admit(') < limits.index('s.active += 1')
    obligations['upstream_permit_never_exceeds_limit']=smt('upstream_admit',
        '(assert admitted) (assert (or (bvuge active limit) (bvugt (bvadd active (_ bv1 64)) (_ bv16 64))))')
    obligations['cancelled_waiter_cannot_start_a_cloud_read']=smt('upstream_admit',
        '(assert cancelled) (assert admitted)')
    obligations['live_waiter_can_use_available_capacity']=smt('upstream_admit',
        '(assert (not cancelled)) (assert (bvult active limit)) (assert (bvule limit (_ bv16 64))) (assert (not admitted))')
    obligations['bridge_slice_within_fetched_block']=smt('bridge_read_bounds',
        '(assert admitted) (assert (or (bvugt start offset) (bvugt offset (ite (bvult end stop) end stop)) (bvugt stop size) (bvugt (bvsub stop start) (_ bv4194304 64))))')
    accounts=(ROOT/'crates/dl-core/src/store/quark_accounts.rs').read_text()
    assert 'crate::safety::quark_generation_reusable(' in accounts
    obligations['quark_bound_identity_cannot_be_reassigned']=smt('quark_generation_reusable',
        '(assert admitted) (assert (or (and identified (not same_subject)) (and (not identified) (not same_grant))))')
    bridge=(ROOT/'crates/dl-core/src/pan/gopeed.rs').read_text()
    assert 'window.enter(&demand.client).await?' in bridge
    assert bridge.index('window.enter(&demand.client).await?') < bridge.index('read_block(self, probe,')
    assert "crate::safety::bridge_read_bounds(" in bridge
    assert bridge.index('crate::safety::bridge_block_allowed(')<bridge.index('cache.blocks.insert(index')
    assert bridge.index('mega::verify(')<bridge.index('crate::safety::bridge_block_allowed(')
    obligations['bridge_last_block_requires_verification']=smt('bridge_block_allowed',
        '(assert admitted) (assert (or (bvuge present total) (and (= (bvadd present (_ bv1 64)) total) (not verified))))')
    for path in ['pan.rs','pan/pan123.rs']:
        assert 'crate::safety::cloud_save_allowed(' in (ROOT/'crates/dl-core/src'/path).read_text()
    obligations['cloud_mutation_requires_consent_and_budget']=smt('cloud_save_allowed',
        '(assert admitted) (assert (or (not consent) (= cap (_ bv0 64)) (bvugt size cap)))')
    assert transfer.count('crate::safety::bounded_range_allowed(')==1
    obligations['bounded_request_makes_progress_within_segment']=smt('bounded_range_allowed',
        '(assert admitted) (assert (not (and (bvult start next) (bvule next end) (bvule (bvsub ((_ zero_extend 1) next) ((_ zero_extend 1) start)) ((_ zero_extend 1) limit)))))')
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
        'ignored_cancelled_waiter':smt('upstream_admit','(assert cancelled) (assert admitted)','sat','(and (bvult active limit) (bvule limit (_ bv16 64)))'),
        'removed_package_digest_check':smt('package_allowed','(assert admitted) (assert (not verified))','sat','(= size (_ bv1 64))'),
        'removed_overflow_checks':smt('chunk_allowed',f'(assert admitted)\n(assert (not {physical}))','sat',weak),
        'removed_retained_byte_check':smt('fresh_whole_allowed','(assert admitted)\n(assert (not (= done (_ bv0 64))))','sat','(and ok first known (= start (_ bv0 64)) (= end size))'),
    }
    paths=['crates/dl-cli/src/installer.rs','crates/dl-core/src/pan/concurrency.rs','crates/dl-core/src/store/quark_accounts.rs','crates/dl-core/src/pan/gopeed.rs','crates/dl-core/src/pan.rs','crates/dl-core/src/pan/pan123.rs','crates/dl-core/src/safety.rs','crates/dl-core/src/transfer.rs','verification/predicates.py','verification/check.py']
    report={'status':'passed','solver':run(['z3','--version']),'smt_obligations':obligations,'mutation_counterexamples':negatives,'sha256':{p:hashlib.sha256((ROOT/p).read_bytes()).hexdigest() for p in paths},'scope':'Generated transfer arithmetic, whole-200, bounded range, cloud-save and package integrity guards. Not a proof of the complete downloader, DB/filesystem/network, providers, or decoder correctness.'}
    (ROOT/'verification/last-report.json').write_text(json.dumps(report,indent=2)+'\n')
    print(json.dumps(report,indent=2))


if __name__=='__main__':
    main()
