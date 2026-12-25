import unittest
from soak import drops_per_hour
class DropSoakTests(unittest.TestCase):
 def test_rates_cover_only_the_soak_window(self):
  first={'started_unix_ms':1,'reports':10,'missing_reports':1,'incidents_by_cause':{'packet_loss':4},'frames_by_cause':{'packet_loss':9}}
  last={'started_unix_ms':1,'reports':3610,'missing_reports':3,'incidents_by_cause':{'packet_loss':10,'late':3},'frames_by_cause':{'packet_loss':20,'late':3}}
  row=drops_per_hour(first,last,1800)
  self.assertEqual(row['incidents_by_cause'],{'packet_loss':6,'late':3})
  self.assertEqual(row['incidents_per_hour_by_cause'],{'packet_loss':12.0,'late':6.0})
  self.assertEqual(row['incidents_per_hour'],18.0)
  self.assertEqual((row['receiver_reports'],row['missing_reports']),(3600,2))
 def test_an_old_receiver_reports_nothing_and_a_restart_is_refused(self):
  empty={'started_unix_ms':2,'reports':0,'incidents_by_cause':{},'frames_by_cause':{}}
  row=drops_per_hour(None,empty,600)
  self.assertEqual((row['receiver_reports'],row['incidents_per_hour']),(0,0))
  with self.assertRaises(RuntimeError):drops_per_hour({'started_unix_ms':1},empty,600)
if __name__=='__main__':unittest.main()
