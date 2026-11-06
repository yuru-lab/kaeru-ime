"""Evaluation bookkeeping tests; synthetic metadata only."""
import importlib.util
import unittest
from pathlib import Path
spec=importlib.util.spec_from_file_location('mozc_eval',Path(__file__).resolve().parents[1]/'eval/run_mozc_smoke.py')
evaluation=importlib.util.module_from_spec(spec);spec.loader.exec_module(evaluation)

class EvaluationTests(unittest.TestCase):
    def test_model_failure_remains_in_denominator(self):
        observations=[{'id':'failed','status':'model_process_error','preferred_text':'橋','quality_comparison':True,'baseline_matches_preference':True,'assisted_matches_preference':None,'target_in_model_top8':True},
                      {'id':'good','status':'observed','preferred_text':'箸','quality_comparison':True,'baseline_matches_preference':False,'assisted_matches_preference':True,'target_in_model_top8':True}]
        summary=evaluation.summarize(observations)
        self.assertEqual(summary['native_eligible_single_segment_preference_cases'],2)
        self.assertEqual(summary['assisted_observed_cases'],1)
        self.assertEqual(summary['assisted_missing_cases'],['failed'])
        self.assertEqual(summary['baseline_matches_all_eligible'],1)
        self.assertEqual(summary['errors'],['failed'])
    def test_wrong_order_fails_structure_check(self):
        segment={'index':1,'candidates':[{'index':0,'text':'橋'},{'index':1,'text':'箸'}]}
        with self.assertRaises(AssertionError):evaluation.verify_native_baseline(segment,{'segment_index':1,'candidate_order':[1,0],'selected_text':'箸'})
    def test_wrong_segment_fails_structure_check(self):
        with self.assertRaises(AssertionError):evaluation.verify_native_baseline({'index':1,'candidates':[{'index':0,'text':'です'}]},{'segment_index':0,'candidate_order':[0],'selected_text':'です'})
    def test_matching_metadata_passes(self):
        evaluation.verify_native_baseline({'index':1,'candidates':[{'index':0,'text':'です'}]},{'segment_index':1,'candidate_order':[0],'selected_text':'です'})

    def test_pending_result_is_not_counted_as_assistance(self):
        segment={'index':0,'candidates':[{'index':0,'text':'橋'}]}
        update={'segment_index':0,'candidate_order':[0],'selected_text':'橋','revision':1,'mozc_revision':'a'*40,'phase':'base','detail':'reranking_pending'}
        with self.assertRaises(AssertionError):evaluation.verify_assisted_updates(segment,[update],'a'*40)
    def test_terminal_selected_text_must_match_index(self):
        segment={'index':0,'candidates':[{'index':0,'text':'橋'},{'index':1,'text':'箸'}]}
        base={'segment_index':0,'candidate_order':[0,1],'selected_text':'橋','revision':1,'mozc_revision':'a'*40,'phase':'base','detail':'reranking_pending'}
        bad={**base,'candidate_order':[1,0],'selected_text':'橋','phase':'reranked','detail':'model'}
        with self.assertRaises(AssertionError):evaluation.verify_assisted_updates(segment,[base,bad],'a'*40)

    def test_unscored_surface_cannot_be_promoted(self):
        candidates=[{'index':i,'text':'v'+str(i)} for i in range(9)]
        segment={'index':0,'candidates':candidates}
        base={'segment_index':0,'candidate_order':list(range(9)),'selected_text':'v0','revision':1,'mozc_revision':'a'*40,'phase':'base','detail':'reranking_pending'}
        bad={**base,'candidate_order':[8]+list(range(8)),'selected_text':'v8','phase':'reranked','detail':'model'}
        with self.assertRaises(AssertionError):evaluation.verify_assisted_updates(segment,[base,bad],'a'*40)

    def test_unchanged_original_order_may_have_interleaved_tail(self):
        candidates=[{'index':i,'text':'v'+str(i)} for i in range(9)]+[{'index':9,'text':'v0'}]
        segment={'index':0,'candidates':candidates}
        base={'segment_index':0,'candidate_order':list(range(10)),'selected_text':'v0','revision':1,'mozc_revision':'a'*40,'phase':'base','detail':'reranking_pending'}
        final={**base,'phase':'reranked','detail':'model'}
        evaluation.verify_assisted_updates(segment,[base,final],'a'*40)

if __name__=='__main__':unittest.main()
