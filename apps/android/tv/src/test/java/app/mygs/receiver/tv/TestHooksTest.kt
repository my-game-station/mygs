package app.mygs.receiver.tv

import org.junit.Assert.assertFalse
import org.junit.Test
import app.mygs.receiver.BuildConfig

/** a build without -PmygsTestHooks=true has no stream test hook. */
class TestHooksTest {
 @Test fun test_hooks_are_off_by_default(){assertFalse(BuildConfig.TEST_HOOKS)}
 /** The pairing cards' PNG renderer (Robolectric) is compiled only with the switch on. */
 @Test fun join_shots_only_with_test_hooks(){
  val built=runCatching{Class.forName("app.mygs.receiver.tv.JoinPanelShots")}.isSuccess
  org.junit.Assert.assertEquals(BuildConfig.TEST_HOOKS,built)
 }
}
