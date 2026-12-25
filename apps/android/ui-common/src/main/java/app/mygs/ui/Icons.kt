package app.mygs.ui

import androidx.compose.ui.AbsoluteAlignment
import androidx.compose.ui.Alignment
import app.mygs.core.panel.PlayTab
import app.mygs.core.stream.*

// Icons and colours for the shared panel, overlay and settings types.

fun PlayTab.icon()=when(this){
 PlayTab.PICTURE->R.drawable.ic_monitor;PlayTab.STREAM->R.drawable.ic_wifi;PlayTab.SOUND->R.drawable.ic_volume_2
 PlayTab.CONTROLS->R.drawable.ic_gamepad_2;PlayTab.INFO->R.drawable.ic_gauge;PlayTab.LEAVE->R.drawable.ic_log_out
}

/** The desktop's section icons by section id or name (Sections.svelte `groupIcon`). */
fun sectionIcon(id:String):Int {
 val s=id.lowercase()
 fun has(vararg words:String)=words.any{it in s}
 return when {
  has("maintenance")->R.drawable.ic_wrench
  has("sound","audio")->R.drawable.ic_volume_2
  has("picture","display","graphics")->R.drawable.ic_monitor
  has("controller","input")->R.drawable.ic_gamepad_2
  has("connection","delivery")->R.drawable.ic_radio
  has("look")->R.drawable.ic_palette
  else->R.drawable.ic_sliders_horizontal
 }
}

/** Where the bar sits on the screen: left and right are the screen's sides in every language. */
fun BarPosition.alignment()=when(this){
 BarPosition.TOP_CENTRE->Alignment.TopCenter;BarPosition.TOP_LEFT->AbsoluteAlignment.TopLeft;BarPosition.TOP_RIGHT->AbsoluteAlignment.TopRight
 BarPosition.BOTTOM_CENTRE->Alignment.BottomCenter;BarPosition.BOTTOM_LEFT->AbsoluteAlignment.BottomLeft;BarPosition.BOTTOM_RIGHT->AbsoluteAlignment.BottomRight
}

fun kindColor(k:Kind)=when(k){Kind.FPS->MygsColors.StatFps;Kind.NET->MygsColors.StatNet;Kind.CPU->MygsColors.StatCpu;Kind.GPU->MygsColors.StatGpu;Kind.RAM->MygsColors.StatRam;Kind.TIME->MygsColors.StatTime;Kind.LOSS->MygsColors.Warn;Kind.PHONE->MygsColors.StatPhone}
fun levelColor(l:Level)=when(l){Level.OK->MygsColors.Foreground;Level.WARN->MygsColors.Warn;Level.BAD->MygsColors.Danger}
