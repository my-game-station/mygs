package app.mygs.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.mygs.core.join.Roster
import app.mygs.core.join.RosterPlayer

// The running game's player seats and a prompt's choice cards, shared by the TV and the phone
// (the desktop's NowPlaying.svelte and UI-Dialog choice cards).

/** The seats' sizes: the TV's ten-foot ones and the phone's. */
data class SeatSizes(val pad:Dp,val height:Dp,val number:TextUnit,val name:TextUnit,val line:TextUnit,val gap:Dp){
 companion object {
  val TV=SeatSizes(96.dp,200.dp,18.sp,16.sp,13.sp,14.dp)
  val PHONE=SeatSizes(52.dp,132.dp,14.sp,12.sp,11.sp,8.dp)
 }
}

internal val PAD_FAMILY=mapOf("dualsense" to "dualsense","dualsense_edge" to "dualsense_edge","dualshock4" to "dualshock4","switch_pro" to "switch_pro","xbox" to "xbox_series","xbox_360" to "xbox_360","plain" to "generic")
internal val PAD_NAME=mapOf("dualsense" to "DualSense","dualsense_edge" to "DualSense Edge","dualshock4" to "DualShock 4","switch_pro" to "Switch Pro","xbox" to "Xbox","xbox_360" to "Xbox 360","plain" to "Controller")

/**
 * Four seats in a row. A taken seat: its number, the controller drawn, the controller and the
 * device. An empty seat: [empty] (Join). [seat] gives each seat its focus and click (the app's own focus
 * look); [hint] is drawn under a taken seat (the phone's ◀ ▶).
 */
@Composable
fun PlayerSeats(roster:Roster,sizes:SeatSizes,empty:String="Join",seat:@Composable (index:Int,player:RosterPlayer?)->Modifier,hint:@Composable (RosterPlayer)->Unit={}){
 Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(sizes.gap)){
  for(i in 0 until 4){
   val p=roster.players.firstOrNull{it.player==i+1}
   val corner=LocalControls.current.sizes.cardRadius;val shape=RoundedCornerShape(corner)
   // Its focus outside the clip: the mark and the growth are the seat's, not only its words'.
   val base=Modifier.weight(1f).height(sizes.height).then(seat(i,p)).clip(shape)
   val look=if(p!=null)base.background(Color(0xCC0D1117)).border(1.5.dp,MygsColors.Ok.copy(alpha=0.55f),shape)
    else base.background(Color(0x800D1117)).drawBehind{
     drawRoundRect(Color.White.copy(alpha=0.3f),cornerRadius=androidx.compose.ui.geometry.CornerRadius(corner.toPx()),
      style=androidx.compose.ui.graphics.drawscope.Stroke(1.5.dp.toPx(),pathEffect=PathEffect.dashPathEffect(floatArrayOf(10f,8f))))
    }
   Box(look.padding(8.dp)){
    BasicText("P${i+1}",Modifier.align(Alignment.TopStart),style=TextStyle(fontSize=sizes.number,fontWeight=FontWeight.ExtraBold,color=if(p!=null)MygsColors.Ok else MygsColors.Muted))
    Column(Modifier.fillMaxSize().padding(top=sizes.number.value.dp),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.Center){
     if(p!=null){
      PadArt(PAD_FAMILY[p.family]?:"generic",Modifier.width(sizes.pad*PAD_ART_RATIO).height(sizes.pad),labels=false)
      Text(PAD_NAME[p.family]?:"Controller",sizes.name,MygsColors.Foreground,FontWeight.Bold)
      Text(if(p.yours)"This device" else p.device?:"Unknown",sizes.line,MygsColors.Muted,FontWeight.Normal)
      hint(p)
     } else {
      Text("+",(sizes.pad.value*0.6f).sp,MygsColors.Muted,FontWeight.Light)
      Text(empty,sizes.name,MygsColors.Foreground,FontWeight.Bold)
     }
    }
   }
  }
 }
}

/** What a prompt's choice is: the main way, a destructive one, or leaving things as they are. */
enum class ChoiceKind { PRIMARY, DANGER, PLAIN }

@Composable
private fun Text(text:String,size:TextUnit,color:Color,weight:FontWeight,maxLines:Int=1)=
 BasicText(text,style=TextStyle(fontSize=size,color=color,fontWeight=weight,textAlign=TextAlign.Start),maxLines=maxLines,overflow=TextOverflow.Ellipsis)
