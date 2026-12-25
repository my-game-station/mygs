package app.mygs.phone.play

import app.mygs.core.settings.Choice
import app.mygs.core.settings.ClientSettings
import app.mygs.core.settings.RowSpec
import app.mygs.core.settings.SettingInfo
import app.mygs.core.settings.SliderRange
import app.mygs.core.stream.Phase
import app.mygs.core.virtual.GyroMode
import app.mygs.core.virtual.GyroSetting
import app.mygs.core.virtual.Kind
import app.mygs.core.virtual.OnScreen
import app.mygs.core.virtual.VirtualController
import app.mygs.core.virtual.defaults
import app.mygs.core.virtual.setGameDefault
import app.mygs.phone.PhoneApp
import app.mygs.phone.Route
import app.mygs.receiver.HapticMode
import app.mygs.receiver.HapticSettings
import app.mygs.ui.Cue
import kotlin.math.roundToInt

/** The Controller row's key: its list is the controller sheet, not a choice list. */
const val CONTROLLER_ROW="controls:controller"

/** The Guide button row's key: it closes the panel and taps Guide to the game ([PhonePlayer.guideButton]). */
const val GUIDE_ROW="controls:guide"

/** What the gyro can do for a [kind]: motion only through a DualSense, the right stick only on a controller. */
fun gyroChoices(kind:Kind):List<Choice<GyroMode>> = listOfNotNull(
 Choice(GyroMode.OFF,"Off"),
 if(kind==Kind.PS5)Choice(GyroMode.MOTION,"Motion") else null,
 if(kind.type!=null)Choice(GyroMode.STICK,"Aim with stick") else null,
 Choice(GyroMode.MOUSE,"Mouse"),
)
/** Gyro sensitivity in percent of the layout's own scale. */
val GYRO_SENSITIVITY=SliderRange(25,300,25)

/**
 * The Controls tab's own rows, On / Off / Auto first (it lasts for this game); all apply at once. Guide button shows
 * while a controller plays. Vibration and
 * its strength are Settings' own, saved and played at once. The controller and its gyro belong to the playing
 * virtual controller: a pick also becomes this game's default, and a ready-made one is copied before it changes.
 */
fun controlsRows(app:PhoneApp,openList:(String)->Unit):List<RowSpec> {
 val s=app.settings;val player=app.player;val session=player.session
 val onScreen=RowSpec.Pick("controls:on_screen",SettingInfo("On-screen controller",""),ON_SCREEN,session.onScreen){session.onScreen(it)}
 val vc=session.virtual?:return listOf(onScreen)
 val live={player.haptics(HapticSettings(mode=s.haptics),ClientSettings.hapticGain(s.strength))}
 val gyro=vc.gyro
 return listOfNotNull(
  onScreen,
  RowSpec.Link(CONTROLLER_ROW,SettingInfo("Controller",""),vc.name,open={openList(CONTROLLER_ROW)}),
  RowSpec.Link("controls:edit",SettingInfo("Edit layout",""),"",open={editLayout(app)}),
  if(session.hasGuide)RowSpec.Link(GUIDE_ROW,SettingInfo("Guide button",""),"",open=player::guideButton) else null,
  RowSpec.Pick("controls:haptics",SettingInfo("Vibration",""),ClientSettings.HAPTICS,s.haptics){s.changeHaptics(it);live()},
  if(s.haptics==HapticMode.OFF)null else RowSpec.Pick("controls:strength",SettingInfo("Vibration strength",""),ClientSettings.STRENGTHS,s.strength){s.changeStrength(it);live()},
  if(s.haptics==HapticMode.OFF)null else RowSpec.Link("controls:test",SettingInfo("Test vibration",""),"",open=player::testVibration),
  RowSpec.Pick("controls:gyro",SettingInfo("Gyro",""),gyroChoices(vc.kind),gyro.mode){saveGyro(app,gyro.copy(mode=it))},
  if(gyro.mode==GyroMode.OFF)null else RowSpec.Slider("controls:gyro_sensitivity",SettingInfo("Gyro sensitivity",""),(gyro.sensitivity*100).roundToInt(),GYRO_SENSITIVITY,
   {saveGyro(app,gyro.copy(sensitivity=it/100f))}){"$it%"},
 )
}

/** A controller picked in the panel plays now and becomes this game's default on this phone. */
fun pickController(app:PhoneApp,vc:VirtualController){app.player.session.pick(vc);gameDefault(app,vc)}

private fun gameDefault(app:PhoneApp,vc:VirtualController){
 val title=(app.player.phase as? Phase.Playing)?.title?:return
 if(!setGameDefault(app.virtuals,title,vc.id))app.cue(Cue.ERROR)
}

/** The playing virtual controller, or for a ready-made one (never changed) a saved copy that then plays as the game's default. */
private fun writable(app:PhoneApp):VirtualController? {
 val vc=app.player.session.virtual?:return null
 if(defaults().none{it.id==vc.id})return vc
 return app.virtuals.duplicate(vc.id)?.also{pickController(app,it)}
}

private fun saveGyro(app:PhoneApp,g:GyroSetting){
 val next=writable(app)?.copy(gyro=g)
 if(next!=null&&app.virtuals.save(next))app.player.session.pick(next) else app.cue(Cue.ERROR)
}

/** The layout editor for the playing controller (a ready-made one as a copy, as on the Controllers tab); the panel stays open behind it. */
private fun editLayout(app:PhoneApp){
 val target=writable(app)?:return app.cue(Cue.ERROR)
 app.go(Route.Editor(target.id))
}

private val ON_SCREEN=listOf(Choice(OnScreen.ON,"On"),Choice(OnScreen.OFF,"Off"),Choice(OnScreen.AUTO,"Auto"),Choice(OnScreen.BOTH,"With controller"))
