"""Adversarial bookkeeping tests without loading native/model artifacts."""
from copy import deepcopy
import importlib.util
import json
import os
import selectors
import time
import tempfile
from types import SimpleNamespace
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location('resident_evaluation', Path(__file__).resolve().parents[1] / 'eval/run_resident_smoke.py')
evaluation = importlib.util.module_from_spec(spec)
spec.loader.exec_module(evaluation)


def fixture():
    native = {'backend': 'mozc_converter', 'format_version': 1, 'mozc_revision': 'a' * 40, 'reading': 'はしです',
              'segments': [
                  {'index': 0, 'reading': 'はし', 'total_candidates': 4,
                   'candidates': [{'index': 0, 'text': '橋'}, {'index': 2, 'text': '箸'}, {'index': 3, 'text': '橋'}]},
                  {'index': 1, 'reading': 'です', 'total_candidates': 1, 'candidates': [{'index': 0, 'text': 'です'}]}]}
    order = {'mozc_revision': 'a' * 40, 'revision': 9, 'segment_index': 0, 'phase': 'base',
             'detail': 'reranking_pending', 'candidate_order': [0, 2, 3], 'selected_text': '橋', 'base_us': 2, 'total_us': 3}
    base = {'event': 'conversion', 'request_id': 12, 'terminal': False, 'native': native,
            'order': order, 'full_text': '橋です', 'elapsed_us': 100}
    final = {'event': 'conversion', 'request_id': 12, 'terminal': True,
             'order': {**order, 'phase': 'reranked', 'detail': 'real_model', 'candidate_order': [2, 0, 3],
                       'selected_text': '箸', 'total_us': 200}, 'full_text': '箸です', 'elapsed_us': 250}
    return [base, final]


class ResidentEvaluationTests(unittest.TestCase):
    def verify(self, events):
        return evaluation.verify_sequence(events, 12, 'はしです')

    def test_real_native_index_permutation_and_other_segments_pass(self):
        _, final = self.verify(fixture())
        self.assertEqual(final['candidate_order'], [2, 0, 3])

    def test_no_terminal_fails(self):
        with self.assertRaisesRegex(AssertionError, 'terminal'):
            self.verify(fixture()[:1])

    def test_old_request_id_fails(self):
        events = fixture(); events[1]['request_id'] = 11
        with self.assertRaisesRegex(AssertionError, 'request ID'):
            self.verify(events)

    def test_changed_other_segment_fails(self):
        events = fixture(); events[1]['full_text'] = '箸でした'
        with self.assertRaisesRegex(AssertionError, 'Untouched segment'):
            self.verify(events)

    def test_dropped_native_duplicate_identity_fails(self):
        events = fixture(); events[1]['order']['candidate_order'] = [2, 0]
        with self.assertRaisesRegex(AssertionError, 'identity'):
            self.verify(events)

    def test_duplicate_native_index_fails(self):
        events = fixture(); events[0]['native']['segments'][0]['candidates'][2]['index'] = 0
        with self.assertRaisesRegex(AssertionError, 'duplicate'):
            self.verify(events)

    def test_duplicate_surface_group_reordered_fails(self):
        events = fixture(); events[1]['order']['candidate_order'] = [2, 3, 0]
        with self.assertRaisesRegex(AssertionError, 'duplicate-surface'):
            self.verify(events)

    def test_selected_text_must_match_index(self):
        events = fixture(); events[1]['order']['selected_text'] = '端'; events[1]['full_text'] = '端です'
        with self.assertRaisesRegex(AssertionError, 'Selected text'):
            self.verify(events)

    def test_fallback_must_preserve_entire_native_order(self):
        events = fixture(); events[1]['order']['phase'] = 'base'; events[1]['order']['detail'] = 'deadline_fallback'
        with self.assertRaisesRegex(AssertionError, 'Native baseline'):
            self.verify(events)

    def test_unchanged_fallback_passes(self):
        events = fixture(); events[1]['order'] = {**events[0]['order'], 'detail': 'deadline_fallback'}
        events[1]['full_text'] = '橋です'
        self.verify(events)

    def test_changed_mozc_revision_fails(self):
        events = fixture(); events[1]['order']['mozc_revision'] = 'b' * 40
        with self.assertRaisesRegex(AssertionError, 'identity'):
            self.verify(events)

    def test_changed_engine_revision_fails(self):
        events = fixture(); events[1]['order']['revision'] = 10
        with self.assertRaisesRegex(AssertionError, 'identity'):
            self.verify(events)

    def test_mutated_native_snapshot_fails(self):
        events = fixture(); events[1]['native'] = deepcopy(events[0]['native']); events[1]['native']['reading'] = 'かみです'
        with self.assertRaisesRegex(AssertionError, 'mutated'):
            self.verify(events)

    def test_wrong_initial_native_reading_fails(self):
        events = fixture(); events[0]['native']['reading'] = 'かみです'
        with self.assertRaisesRegex(AssertionError, 'reading'):
            self.verify(events)

    def test_terminal_flag_cannot_disagree_with_pending(self):
        events = fixture(); events[1]['order']['detail'] = 'reranking_pending'
        with self.assertRaisesRegex(AssertionError, 'Terminal flag'):
            self.verify(events)

    def test_repeated_final_event_fails(self):
        events = fixture(); events.append(deepcopy(events[1]))
        with self.assertRaisesRegex(AssertionError, 'Too many'):
            self.verify(events)

    def test_private_single_baseline_can_be_terminal(self):
        events = fixture()[:1]; events[0]['terminal'] = True; events[0]['order']['detail'] = 'private_mode_model_and_history_disabled'
        self.verify(events)

    def test_percentiles_are_nearest_rank(self):
        self.assertEqual(evaluation.percentile_summary(list(range(1, 101))), {'n': 100, 'p50': 50, 'p95': 95, 'p99': 99, 'max': 100})
        self.assertIsNone(evaluation.percentile_summary([])['p95'])

    def test_missing_quality_response_remains_in_denominator(self):
        observations = [{'id': 'failed', 'preferred_text': '橋', 'structure_verified': False},
                        {'id': 'observed', 'preferred_text': '箸', 'structure_verified': True, 'quality_comparison': True,
                         'baseline_matches_preference': False, 'assisted_matches_preference': True, 'target_in_model_top8': True,
                         'events': fixture(), 'final_phase': 'reranked', 'final_detail': 'real_model'}]
        summary = evaluation.summarize_observations(observations)
        self.assertEqual(summary['predeclared_preference_cases'], 2)
        self.assertEqual(summary['paired_observed_cases'], 1)
        self.assertEqual(summary['missing_preference_cases'], ['failed'])
        self.assertEqual(summary['errors'], ['failed'])

    def test_sensitive_counter_increment_fails(self):
        event = {'event': 'conversion', 'request_id': 12, 'terminal': True, 'phase': 'suppressed', 'detail': 'sensitive_input_excluded'}
        before = {'mozc': {'requests': 0}, 'model': {'requests': 0}}
        after = {'mozc': {'requests': 1}, 'model': {'requests': 0}}
        with self.assertRaisesRegex(AssertionError, 'changed worker counters'):
            evaluation.verify_suppressed(event, 12, ['synthetic'], before, after)

    def test_sensitive_extra_echo_field_fails(self):
        event = {'event': 'conversion', 'request_id': 12, 'terminal': True, 'phase': 'suppressed', 'detail': 'sensitive_input_excluded', 'reading': 'synthetic'}
        stats = {'mozc': {'requests': 0}, 'model': {'requests': 0}}
        with self.assertRaisesRegex(AssertionError, 'exposed'):
            evaluation.verify_suppressed(event, 12, ['synthetic'], stats, stats)

    def test_old_result_after_new_baseline_fails(self):
        events = [{'event': 'conversion', 'request_id': 14, 'native': {}}, {'event': 'conversion', 'request_id': 13}]
        with self.assertRaisesRegex(AssertionError, 'Old result'):
            evaluation.verify_no_stale(events, 14)

    def test_old_result_before_new_baseline_permitted(self):
        events = [{'event': 'conversion', 'request_id': 13}, {'event': 'conversion', 'request_id': 14, 'native': {}}, {'event': 'conversion', 'request_id': 14}]
        evaluation.verify_no_stale(events, 14)

    def test_existing_output_is_preserved_before_replacement(self):
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp) / 'resident-test.json'
            self.assertIsNone(evaluation.preserve_previous_report(output))
            original = '{"old_observation":133.3929269994769}\n'
            output.write_text(original)
            previous = evaluation.preserve_previous_report(output)
            self.assertEqual(previous.read_text(), original)
            self.assertFalse(output.exists())
            output.write_text('{"new_observation":35.67}')
            another = evaluation.preserve_previous_report(output)
            self.assertNotEqual(previous, another)
            self.assertEqual(previous.read_text(), original)

    def test_fixed_cases_sha_and_denominator(self):
        data = evaluation.load_fixture(evaluation.ROOT / 'eval/mozc_smoke_cases.json')
        self.assertEqual(len(data['cases']), 20)


class BoundedReadTests(unittest.TestCase):
    def setUp(self):
        read_fd, self.write_fd = os.pipe()
        self.reader = os.fdopen(read_fd, 'rb', buffering=0)
        self.pipeline = evaluation.Pipeline.__new__(evaluation.Pipeline)
        self.pipeline.buffer = bytearray()
        self.pipeline.timeout = .02
        self.pipeline.events = []
        self.pipeline.process = SimpleNamespace(stdout=self.reader, poll=lambda: None)
        self.pipeline.selector = selectors.DefaultSelector()
        self.pipeline.selector.register(self.reader, selectors.EVENT_READ)

    def tearDown(self):
        self.pipeline.selector.close()
        self.reader.close()
        if self.write_fd is not None:
            os.close(self.write_fd)

    def test_no_output_and_partial_line_have_bounded_wait(self):
        os.write(self.write_fd, b'{"event":')
        started = time.monotonic()
        with self.assertRaises(TimeoutError):
            self.pipeline.read_event(.02)
        self.assertLess(time.monotonic() - started, 1)

    def test_multiple_buffered_events_do_not_need_another_read(self):
        events = [{'event': 'ready'}, {'event': 'stats'}]
        os.write(self.write_fd, ("\n".join(map(json.dumps, events)) + "\n").encode())
        self.assertEqual(self.pipeline.read_event(.02), events[0])
        self.assertEqual(self.pipeline.read_event(.02), events[1])

    def test_early_eof_is_error_not_an_infinite_loop(self):
        os.close(self.write_fd); self.write_fd = None
        with self.assertRaisesRegex(RuntimeError, 'stdout closed'):
            self.pipeline.read_event(.02)

    def test_oversized_partial_event_rejected(self):
        self.pipeline.buffer = bytearray(b'x' * (evaluation.MAX_EVENT_BYTES + 1))
        with self.assertRaisesRegex(AssertionError, 'output bound'):
            self.pipeline.read_event(.02)


if __name__ == '__main__':
    unittest.main()
