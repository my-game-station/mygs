#!/usr/bin/env python3
"""Decode a CPU synthetic AnnexB fixture while preserving nonzero common PTS."""
import json,subprocess,tempfile,unittest
from pathlib import Path
from timed_recording import video_samples,audio_samples,rows
class TimedRecording(unittest.TestCase):
 def test_real_decoder_preserves_source_pts_instead_of_indexing_frames(self):
  with tempfile.TemporaryDirectory()as folder:
   p=Path(folder);video=p/'video.ts'
   subprocess.run(['ffmpeg','-v','error','-f','lavfi','-i','color=c=white:s=32x18:r=30','-frames:v','3','-c:v','libx264','-g','1','-bf','0','-preset','ultrafast','-tune','zerolatency','-f','h264',str(video)],check=True,timeout=10)
   packets=json.loads(subprocess.run(['ffprobe','-v','error','-show_packets','-show_entries','packet=pos,size','-of','json',str(video)],check=True,capture_output=True,timeout=10).stdout)['packets']
   timing=[{'offset':int(row['pos']),'length':int(row['size']),'pts_ns':1_000_000_000+i*33_333_333}for i,row in enumerate(packets)]
   (p/'video-timing.jsonl').write_text('\n'.join(json.dumps(row)for row in timing))
   result=video_samples(p,{'video_codec':'h264','video_timing':'video-timing.jsonl'})
   self.assertEqual(len(result),3);self.assertAlmostEqual(result[0][0],1.0);self.assertAlmostEqual(result[2][0],1.066666666);self.assertGreater(result[0][1],200)
 def test_audio_sample_offsets_follow_recorded_pts(self):
  with tempfile.TemporaryDirectory()as folder:
   p=Path(folder);(p/'audio.pcm').write_bytes(b'\x00\x10'*480)
   (p/'audio-timing.jsonl').write_text(json.dumps({'offset':0,'length':960,'pts_ns':1_115_000_000}))
   result=audio_samples(p,{'audio_timing':'audio-timing.jsonl'});self.assertEqual(result[0][0],1.115)
 def test_missing_clock_data_is_rejected(self):
  with tempfile.TemporaryDirectory()as folder:
   path=Path(folder)/'rows.jsonl';path.write_text(json.dumps({'offset':0,'length':4,'pts_ns':None}))
   with self.assertRaises(AssertionError):rows(path,4)
if __name__=='__main__':unittest.main()
