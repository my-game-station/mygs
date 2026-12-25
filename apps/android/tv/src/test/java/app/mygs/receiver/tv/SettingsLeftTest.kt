package app.mygs.receiver.tv

import app.mygs.core.settings.Choice
import app.mygs.core.settings.RowSpec
import app.mygs.core.settings.SettingInfo
import app.mygs.core.settings.SliderRange
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** MyGS Launcher: Left goes on to the Settings rail only where the row has nothing left to change. */
class SettingsLeftTest {
 private val info=SettingInfo("Row","")
 @Test fun leftIsFreeOnlyAtTheStart(){
  val choices=listOf(Choice("off","Off"),Choice("1h","1 hour"))
  assertTrue(RowSpec.Pick("p",info,choices,"off"){}.leftAtStart())
  assertFalse(RowSpec.Pick("p",info,choices,"1h"){}.leftAtStart())
  // A value that is not a choice shows the first.
  assertTrue(RowSpec.Pick("p",info,choices,"3h"){}.leftAtStart())
  assertTrue(RowSpec.Toggle("t",info,false){}.leftAtStart())
  assertFalse(RowSpec.Toggle("t",info,true){}.leftAtStart())
  assertTrue(RowSpec.Slider("s",info,10,SliderRange(10,90),{}).leftAtStart())
  assertFalse(RowSpec.Slider("s",info,11,SliderRange(10,90),{}).leftAtStart())
  // A link uses no Left itself: the row's own handler sends it to the rail.
  assertFalse(RowSpec.Link("l",info,"").leftAtStart())
 }
}
