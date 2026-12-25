package app.mygs.receiver.tv

import android.view.InputDevice
import android.view.KeyEvent
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.Alignment
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import app.mygs.core.pads.padFamily
import app.mygs.receiver.R
import app.mygs.ui.tr

/** Face keys are by position, after MenuKeys normalises the controller's layout. */
enum class PadKey(val label:String){
 A("OK"),
 B("Back"),
 X("X"),
 Y("Y"),
 LB("LB"),
 RB("RB"),
 L2("LT"),
 R2("RT"),
 START("Start"),
 SELECT("Select"),
 DPAD("D-pad"),
 HORIZONTAL("Left / Right"),
 VERTICAL("Up / Down"),
 UP("Up"),
 DOWN("Down"),
 LEFT("Left"),
 RIGHT("Right"),
 GUIDE("Guide"),
 REMOTE_BACK("Back"),
 REMOTE_MENU("Menu"),
 INFO("Info"),
 RED("Red button")
}

internal fun padPromptFamily(family:String,product:Int,name:String):String=
 if(family=="steam"&&(product==0x1205||name.contains("steam deck",ignoreCase=true)))"steam_deck" else family

internal enum class PadIcons(private val glyphs:List<Int>){
 XBOX(listOf(
  R.drawable.pad_xbox_a,R.drawable.pad_xbox_b,R.drawable.pad_xbox_x,R.drawable.pad_xbox_y,
  R.drawable.pad_xbox_lb,R.drawable.pad_xbox_rb,R.drawable.pad_xbox_l2,R.drawable.pad_xbox_r2,
  R.drawable.pad_xbox_start,R.drawable.pad_xbox_select,R.drawable.pad_xbox_dpad,R.drawable.pad_xbox_horizontal,
  R.drawable.pad_xbox_vertical,R.drawable.pad_xbox_up,R.drawable.pad_xbox_down,R.drawable.pad_xbox_left,
  R.drawable.pad_xbox_right
 )),
 PS5(listOf(
  R.drawable.pad_ps_a,R.drawable.pad_ps_b,R.drawable.pad_ps_x,R.drawable.pad_ps_y,
  R.drawable.pad_ps_lb,R.drawable.pad_ps_rb,R.drawable.pad_ps_l2,R.drawable.pad_ps_r2,
  R.drawable.pad_ps_start,R.drawable.pad_ps_select,R.drawable.pad_ps_dpad,R.drawable.pad_ps_horizontal,
  R.drawable.pad_ps_vertical,R.drawable.pad_ps_up,R.drawable.pad_ps_down,R.drawable.pad_ps_left,
  R.drawable.pad_ps_right
 )),
 PS4(listOf(R.drawable.pad_ps4_a,R.drawable.pad_ps4_b,R.drawable.pad_ps4_x,R.drawable.pad_ps4_y)),
 SWITCH(listOf(
  R.drawable.pad_switch_a,R.drawable.pad_switch_b,R.drawable.pad_switch_x,R.drawable.pad_switch_y,
  R.drawable.pad_switch_lb,R.drawable.pad_switch_rb,R.drawable.pad_switch_l2,R.drawable.pad_switch_r2,
  R.drawable.pad_switch_start,R.drawable.pad_switch_select,R.drawable.pad_switch_dpad,R.drawable.pad_switch_horizontal,
  R.drawable.pad_switch_vertical,R.drawable.pad_switch_up,R.drawable.pad_switch_down,R.drawable.pad_switch_left,
  R.drawable.pad_switch_right
 )),
 STEAM(listOf(
  R.drawable.pad_steam_a,R.drawable.pad_steam_b,R.drawable.pad_steam_x,R.drawable.pad_steam_y,
  R.drawable.pad_steam_lb,R.drawable.pad_steam_rb,R.drawable.pad_steam_l2,R.drawable.pad_steam_r2,
  R.drawable.pad_steam_start,R.drawable.pad_steam_select,R.drawable.pad_steam_dpad,R.drawable.pad_steam_horizontal,
  R.drawable.pad_steam_vertical,R.drawable.pad_steam_up,R.drawable.pad_steam_down,R.drawable.pad_steam_left,
  R.drawable.pad_steam_right
 )),
 STEAM_DECK(listOf(
  R.drawable.pad_deck_a,R.drawable.pad_deck_b,R.drawable.pad_deck_x,R.drawable.pad_deck_y,
  R.drawable.pad_deck_lb,R.drawable.pad_deck_rb,R.drawable.pad_deck_l2,R.drawable.pad_deck_r2,
  R.drawable.pad_deck_start,R.drawable.pad_deck_select,R.drawable.pad_deck_dpad,R.drawable.pad_deck_horizontal,
  R.drawable.pad_deck_vertical,R.drawable.pad_deck_up,R.drawable.pad_deck_down,R.drawable.pad_deck_left,
  R.drawable.pad_deck_right
 ));

 fun icon(key:PadKey):Int?=when{
  this!=PS4||key.ordinal<glyphs.size->glyphs.getOrNull(key.ordinal)
  key==PadKey.START->R.drawable.pad_ps4_start
  key==PadKey.SELECT->R.drawable.pad_ps4_select
  else->PS5.icon(key)
 }
}

internal fun padIcons(family:String?):PadIcons?=when(family){
 null->null
 "dualsense","dualsense_edge"->PadIcons.PS5
 "dualshock4"->PadIcons.PS4
 "switch_pro"->PadIcons.SWITCH
 "steam"->PadIcons.STEAM
 "steam_deck"->PadIcons.STEAM_DECK
 else->PadIcons.XBOX
}

/** The family of the controller a key came from, or null when it came from a remote or a keyboard. */
fun padFamilyOf(e:KeyEvent):String?{
 val pad=(e.source and InputDevice.SOURCE_GAMEPAD)==InputDevice.SOURCE_GAMEPAD||(e.source and InputDevice.SOURCE_JOYSTICK)==InputDevice.SOURCE_JOYSTICK
 if(!pad)return null
 val d=e.device?:return "generic"
 return padPromptFamily(padFamily(d.vendorId,d.productId,d.name),d.productId,d.name)
}

/** Keep the shoulder's space when its action is unavailable or the remote is in use. */
@Composable
fun PadHint(key:PadKey,ui:TvUi,modifier:Modifier=Modifier,show:Boolean=true){
 val family=ui.padFamily
 val visible=show&&family!=null
 Box(modifier.size(24.dp).graphicsLayer{alpha=if(visible)0.58f else 0f}
  .then(if(visible)Modifier else Modifier.clearAndSetSemantics{}),contentAlignment=Alignment.Center){
  PadGlyph(key,family)
 }
}

@Composable
internal fun PadGlyph(key:PadKey,family:String?){
 val icon=padIcons(family)?.icon(key)
 if(icon==null)Txt(key.label,Tv.Hint)
 else Image(painterResource(icon),contentDescription=tr(padSpokenLabel(family,key)),Modifier.size(24.dp))
}


private fun padSpokenLabel(family:String?,key:PadKey):String=when(padIcons(family)){
 PadIcons.PS4,PadIcons.PS5->when(key){
  PadKey.A->"Cross";PadKey.B->"Circle";PadKey.X->"Square";PadKey.Y->"Triangle"
  PadKey.LB->"L1";PadKey.RB->"R1";PadKey.L2->"L2";PadKey.R2->"R2";PadKey.START->"Options"
  PadKey.SELECT->if(family=="dualshock4")"Share" else "Create"
  else->key.label
 }
 PadIcons.SWITCH->when(key){
  PadKey.A->"B";PadKey.B->"A";PadKey.X->"Y";PadKey.Y->"X"
  PadKey.LB->"L";PadKey.RB->"R";PadKey.L2->"ZL";PadKey.R2->"ZR";PadKey.START->"Plus";PadKey.SELECT->"Minus"
  else->key.label
 }
 else->when(key){PadKey.A->"A";PadKey.B->"B";PadKey.SELECT->"View";else->key.label}
}
