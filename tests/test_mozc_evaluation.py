"""Evaluation bookkeeping tests; synthetic metadata only."""
import importlib.util
import unittest
import struct
import subprocess
from unittest.mock import patch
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

class FramedColdEvaluationTests(unittest.TestCase):
    @staticmethod
    def response(request_id, body, status=0):
        data=struct.pack('<BBHQIQ',1,0x80,0,request_id,status,123)+body.encode('utf-8')
        return struct.pack('<I',len(data))+data

    def test_native_frames_keep_reading_out_of_argv_and_relaunch_each_case(self):
        stream=(self.response(0,'ready')+self.response(1,'{"reading":"はし"}')
                +self.response(2,'shutdown'))
        def completed(*args, **kwargs):
            return subprocess.CompletedProcess(args[0],0,stdout=stream,stderr=b'')
        with patch.object(evaluation.subprocess,'run',side_effect=completed) as run:
            for _ in range(2):
                result, snapshots, elapsed=evaluation.run_native('はし')
                self.assertEqual(result.returncode,0)
                self.assertEqual(snapshots,[{'reading':'はし'}])
                self.assertGreaterEqual(elapsed,0)
            self.assertEqual(run.call_count,2)
            for call in run.call_args_list:
                self.assertEqual(call.args[0],[str(evaluation.ROOT/'native/mozc_bridge/run.sh')])
                request=call.kwargs['input']
                self.assertIn('はし'.encode('utf-8'),request)
                size,=struct.unpack_from('<I',request)
                self.assertEqual(struct.unpack_from('<BBHQII',request,4),(1,1,0,1,16,0))
                self.assertEqual(request[4+size:],evaluation.native_packet(3,2))

    def test_context_is_sent_only_through_stdin(self):
        with patch.object(evaluation.subprocess,'run',return_value=subprocess.CompletedProcess(
                ['kaeru-ime'],0,stdout='{}\n',stderr='')) as run:
            evaluation.run_json(['kaeru-ime','mozc-import','snapshot.json','--context-stdin'],
                                stdin_text='公開の合成カナリア')
        self.assertNotIn('公開の合成カナリア',run.call_args.args[0])
        self.assertEqual(run.call_args.kwargs['input'],'公開の合成カナリア')

    def test_malformed_native_frames_fail_closed(self):
        valid=self.response(0,'ready')
        for value in [b'\x01',struct.pack('<I',512*1024+1),valid[:-1],
                      struct.pack('<I',12)+b'\0'*12]:
            with self.assertRaises(ValueError):
                evaluation.native_responses(value)

    def test_native_response_identity_and_readiness_are_required(self):
        streams=[self.response(0,'not-ready')+self.response(1,'{}')+self.response(2,'shutdown'),
                 self.response(0,'ready')+self.response(9,'{}')+self.response(2,'shutdown'),
                 self.response(0,'ready')+self.response(1,'{}',1)+self.response(2,'shutdown')]
        for stream in streams:
            result=subprocess.CompletedProcess(['worker'],0,stdout=stream,stderr=b'')
            with patch.object(evaluation.subprocess,'run',return_value=result):
                with self.assertRaises(ValueError):evaluation.run_native('はし')

if __name__=='__main__':unittest.main()
