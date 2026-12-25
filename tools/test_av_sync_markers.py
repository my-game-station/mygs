#!/usr/bin/env python3
"""Pure matcher regressions; no host, GPU, audio device, or network used."""
import unittest
from av_sync_smoke import match_events,EVENT_TIMES
class Matching(unittest.TestCase):
 def test_preserves_offset_larger_than_one_second(self):
  a=match_events([t+1.115 for t in EVENT_TIMES]);v=match_events(EVENT_TIMES)
  self.assertAlmostEqual(v['source_shift_s']-a['source_shift_s'],1.115,places=8)
  self.assertEqual([e['id']for e in a['events']],list(range(5)))
 def test_identifies_missing_initial_and_middle_events(self):
  mapped=match_events([EVENT_TIMES[i]-.7 for i in [1,2,4]])
  self.assertEqual([e['id']for e in mapped['events']],[1,2,4]);self.assertAlmostEqual(mapped['source_shift_s'],.7)
 def test_periodic_schedule_is_rejected_as_ambiguous(self):
  with self.assertRaises(AssertionError):match_events([.1,1.1,2.1],known=[1,2,3,4,5])
 def test_insufficient_evidence_is_rejected(self):
  with self.assertRaises(AssertionError):match_events([1,2])
if __name__=='__main__':unittest.main()
