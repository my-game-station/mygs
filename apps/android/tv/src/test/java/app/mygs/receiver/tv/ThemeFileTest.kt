package app.mygs.receiver.tv

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.unit.Dp
import app.mygs.ui.ART_SHARE
import app.mygs.ui.MygsColors
import app.mygs.ui.LIST_DIM
import app.mygs.ui.LIST_EDGE
import app.mygs.ui.LIST_EDGE_INK
import app.mygs.ui.ROW_TINT
import app.mygs.ui.SWITCH_KNOB
import app.mygs.ui.SWITCH_OFF
import app.mygs.ui.SWITCH_ON
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test
import app.mygs.ui.BLOB_FALLOFF
import app.mygs.ui.BLOB_STOPS
import app.mygs.ui.FROST_DIM
import app.mygs.ui.FROST_PASSES
import app.mygs.ui.FROST_R
import app.mygs.ui.FROST_W
import app.mygs.ui.GLOW_INK
import app.mygs.ui.GLOW_LIGHTEN
import app.mygs.ui.GLOW_MIN_CHROMA
import app.mygs.ui.GRAIN_ALPHA
import app.mygs.ui.GRAIN_SIZE
import app.mygs.ui.HOME_BLOBS
import app.mygs.ui.HOME_GROUND
import app.mygs.ui.LAYER_DIM
import app.mygs.ui.LIFT_GLOW_ALPHA
import app.mygs.ui.LIFT_GLOW_BLUR
import app.mygs.ui.LIFT_GLOW_SPREAD
import app.mygs.ui.LIFT_ROOM_ABOVE
import app.mygs.ui.LIFT_ROOM_BELOW
import app.mygs.ui.LIFT_SHADOW_ALPHA
import app.mygs.ui.LIFT_SHADOW_BLUR
import app.mygs.ui.LIFT_SHADOW_Y
import app.mygs.ui.LIFT_SHEEN_ALPHA
import app.mygs.ui.LIFT_SHEEN_END
import app.mygs.ui.LIFT_SPREAD_FULL
import app.mygs.ui.LIFT_SPREAD_REST
import app.mygs.ui.LIFT_SPREAD_X_FULL
import app.mygs.ui.LIFT_SPREAD_X_REST
import app.mygs.ui.glowInk
import app.mygs.ui.launchStepColor
import app.mygs.core.stream.LaunchSteps

/** assets/theme.json is the launcher's look for the phone and the desktop: it says what the launcher draws. */
class ThemeFileTest {
 private val file=JSONObject(File("../../../assets/theme.json").readText())
 private fun JSONObject.nameSet()=keys().asSequence().toSet()
 private fun hex(c:Int)="#%06X".format(c and 0xFFFFFF)
 private fun hex(c:Color)=hex(c.toArgb())
 private fun button(danger:Boolean,focused:Boolean)=mapOf(
  "fill" to hex(if(!focused)Tv.Raised else if(danger)Tv.DangerFill else Tv.Accent),"ink" to hex(windowInk(danger,focused)))

 private fun code():Map<String,Any> =buildMap{
  with(MygsColors){
   for((n,c) in listOf("background" to Background,"surface" to Surface,"raised" to Raised,"line" to Line,"foreground" to Foreground,"muted" to Muted,
    "accent" to Accent,"accent_soft" to AccentSoft,"danger" to Danger,"danger_fill" to DangerFill,"scrim" to Scrim,"ok" to Ok,"warn" to Warn,
    "on_accent" to OnAccent,"favorite" to Favorite))put("color.$n",hex(c))
  }
  put("ground.color",hex(HOME_GROUND))
  listOf("blue","violet","teal","magenta","indigo").zip(HOME_BLOBS).also{assertEquals(HOME_BLOBS.size,it.size)}.forEach{(n,b)->
   put("ground.field.$n",mapOf("x" to b.x,"y" to b.y,"radius" to b.r,"color" to hex(b.color),"strength" to b.strength))
  }
  put("ground.falloff",BLOB_FALLOFF.toList());put("ground.falloff_at",BLOB_STOPS.toList())
  put("ground.grain_size_px",GRAIN_SIZE);put("ground.grain_alpha_max",GRAIN_ALPHA);put("ground.settings_strength",CALM_ALPHA);put("ground.bar_band_strength",GRADIENT_BAR)
  put("lift.tile_scale",FocusLook.TILE.scale);put("lift.cover_scale",FocusLook.COVER.scale);put("lift.small_scale",FocusLook.SMALL.scale)
  put("lift.shadow_blur_dp",LIFT_SHADOW_BLUR);put("lift.shadow_drop_dp",LIFT_SHADOW_Y);put("lift.shadow_alpha",LIFT_SHADOW_ALPHA)
  put("lift.shadow_height_rest",LIFT_SPREAD_REST);put("lift.shadow_height_full",LIFT_SPREAD_FULL)
  put("lift.shadow_width_rest",LIFT_SPREAD_X_REST);put("lift.shadow_width_full",LIFT_SPREAD_X_FULL)
  put("lift.glow_blur_dp",LIFT_GLOW_BLUR);put("lift.glow_alpha",LIFT_GLOW_ALPHA);put("lift.glow_scale",LIFT_GLOW_SPREAD)
  put("lift.sheen_alpha",LIFT_SHEEN_ALPHA);put("lift.sheen_end",LIFT_SHEEN_END)
  put("lift.room_above_dp",LIFT_ROOM_ABOVE);put("lift.room_below_dp",LIFT_ROOM_BELOW)
  put("glow.ink",hex(GLOW_INK));put("glow.min_chroma",GLOW_MIN_CHROMA);put("glow.lighten",GLOW_LIGHTEN)
  put("row.tint_alpha",ROW_TINT);put("row.grow_max",ROW_GROW_MAX);put("row.others_shade",ROW_SHADE)
  put("frost.copy_width_px",FROST_W);put("frost.box_radius_px",FROST_R);put("frost.box_passes",FROST_PASSES);put("frost.home_blur_dp",HOME_FROST_BLUR)
  put("frost.dim",FROST_DIM);put("frost.dim_without_blur",LAYER_DIM)
  put("panel.edge_alpha",PANEL_EDGE);put("notice.stack_alpha",STACK_ALPHA);put("notice.needs_you_edge_dp",NEEDS_YOU_EDGE);put("window.dim",WINDOW_DIM)
  put("glass.input_color",hex(INPUT_GLASS));put("glass.input_alpha",INPUT_GLASS.alpha)
  put("glass.input_lit_color",hex(INPUT_GLASS_LIT));put("glass.input_lit_alpha",INPUT_GLASS_LIT.alpha);put("glass.input_edge_alpha",INPUT_EDGE.alpha)
  put("bar.tab_pill_alpha",TAB_PILL);put("bar.ink_alpha",BarInk.alpha);put("bar.tab_rest_alpha",TAB_REST)
  put("bar.plate_alpha",PLATE_ALPHA);put("bar.plate_shadow_blur_dp",PLATE_BLUR);put("bar.plate_shadow_drop_dp",PLATE_DROP)
  put("bar.plate_shadow_centre_alpha",PLATE_SHADOW_CENTRE);put("bar.plate_shadow_edge_alpha",PLATE_SHADOW_EDGE)
  put("bar.text_shadow_alpha",BAR_SHADOW.color.alpha);put("bar.text_shadow_blur_px",BAR_SHADOW.blurRadius);put("bar.text_shadow_drop_px",BAR_SHADOW.offset.y)
  put("art.strength",BACKDROP_ALPHA);put("art.scrim_down",SCRIM_DOWN.toList());put("art.scrim_side",SCRIM_SIDE)
  put("art.bar_band_dp",BAR_BAND);put("art.bar_band_alpha",BAR_SCRIM)
  // One value per app: the TV's is drawn here, the others are chosen by hand.
  put("corner.art_share",ART_SHARE);put("corner.control",mapOf("tv" to Tv.ControlRadius,"desktop" to 10,"phone" to 8))
  put("corner.panel",mapOf("tv" to Tv.CardRadius,"desktop" to 16,"phone" to 10))
  put("list.dim",LIST_DIM);put("list.edge_dp",LIST_EDGE);put("list.edge_color",hex(LIST_EDGE_INK))
  put("switch.knob",hex(SWITCH_KNOB));put("switch.on",hex(SWITCH_ON));put("switch.off",hex(SWITCH_OFF))
  assertEquals(hex(MygsColors.Foreground),hex(launchStepColor(LaunchSteps.Step.PENDING)))
  put("launch.step_ahead_alpha",launchStepColor(LaunchSteps.Step.PENDING).alpha)
  put("launch.step_current",hex(launchStepColor(LaunchSteps.Step.CURRENT)));put("launch.step_done",hex(launchStepColor(LaunchSteps.Step.DONE)))
  put("window_button.rest",button(false,false));put("window_button.danger_rest",button(true,false))
  put("window_button.focused",button(false,true));put("window_button.danger_focused",button(true,true))
 }

 /** A colour's alpha is kept in 8 bits, so numbers agree to within half of one such step. */
 private fun same(name:String,want:Any,got:Any){when(want){
  is Dp->same(name,want.value,got)
  is Number->assertEquals(name,want.toDouble(),(got as Number).toDouble(),0.002)
  is List<*>->{got as JSONArray;assertEquals(name,want.size,got.length());want.forEachIndexed{i,v->same("$name[$i]",v!!,got.get(i))}}
  is Map<*,*>->{got as JSONObject;assertEquals(name,want.keys,got.nameSet());want.forEach{(k,v)->same("$name.$k",v!!,got.get(k as String))}}
  else->assertEquals(name,want,got)
 }}

 @Test fun theFileSaysWhatTheLauncherDraws(){
  val values=file.getJSONObject("values");val code=code()
  assertEquals(code.keys.sorted(),values.nameSet().sorted())
  code.forEach{(name,v)->same(name,v,values.getJSONObject(name).get("value"))}
 }

 @Test fun everyValueSaysWhereItIsUsed(){
  val values=file.getJSONObject("values")
  assertEquals(emptyList<String>(),values.nameSet().filter{values.getJSONObject(it).getString("use").isBlank()})
 }

 @Test fun theHaloRuleGivesTheExamples(){
  val examples=file.getJSONObject("rules").getJSONArray("glow_ink_examples")
  for(i in 0 until examples.length()){val e=examples.getJSONObject(i)
   val average=(0xFF shl 24) or e.getString("average").drop(1).toInt(16)
   assertEquals(e.getString("average"),e.getString("ink"),glowInk(intArrayOf(average))?.let(::hex)?:"none")
  }
 }
}
