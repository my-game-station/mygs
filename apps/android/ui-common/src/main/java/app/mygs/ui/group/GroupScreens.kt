package app.mygs.ui.group

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.mygs.core.group.NearbyRow
import app.mygs.core.group.Screen
import app.mygs.ui.LocalControls
import app.mygs.ui.MygsColors
import app.mygs.ui.BasicText

// The group's screens as the TV and the phone both draw them (one layout, docs/design.md): the
// requester's circle, the approver's three circles and Reject, the group name field and Nearby.

/** Always two digits: 7 reads "07". */
fun digitsText(digits:Int)="%02d".format(digits.coerceIn(0,99))

/** The requester's line under its digits. */
fun pickLine(digits:Int,to:String)="Pick ${digitsText(digits)} on $to"

/** A device kind in words; never "computer". */
fun kindWord(kind:String)=when(kind){"phone"->"phone";"tablet"->"tablet";"tv"->"TV";"gamepad"->"handheld";else->"desktop"}

/** The approver's title: a request to pair (both alone) or to join this device's group. */
fun approverTitle(name:String,group:String?)=if(group==null)"$name wants to pair" else "$name wants to join the $group group"

/** The invited device's title and line. */
fun invitedTitle(s:Screen.Invited)="Join the ${s.group} group?"
fun invitedLine(s:Screen.Invited)="From ${s.from}"

/** The dialog's buttons in focus order: the three choices, then Reject. Focus starts on the first choice. */
fun choiceLabels(choices:List<Int>)=choices.map(::digitsText)+REJECT
const val REJECT="Reject"

/** One row of Find devices: its title, its line and its action. */
data class NearbyItem(val id:String,val title:String,val line:String,val action:String)

/**
 * What Find devices lists: an alone device pairs (or, from a member, is added); a group is asked to
 * join, and only an alone device sees groups.
 */
fun nearbyItems(rows:List<NearbyRow>,member:Boolean)=rows.filter{!member||!it.group}.map{r->
 if(r.group)NearbyItem(r.id,"${r.name} group",if(r.devices==1)"1 device" else "${r.devices} devices","Ask to join")
 else NearbyItem(r.id,r.name,kindWord(r.kind),if(member)"Add" else "Pair")
}

/** The time left as "1:40". */
fun countdown(secondsLeft:Int)=secondsLeft.coerceAtLeast(0).let{"%d:%02d".format(it/60,it%60)}

/** The approver's circles (three, focusable) and the requester's one (not focusable): one shape so the eye matches them. */
enum class CircleStyle{APPROVER,REQUESTER}

/**
 * Two digits in a circle. Focus, hover or a press grow it to 1.08 with an accent glow, tint and edge; a press or
 * [picked] fills it with the accent; [dim] fades it to 42% (another circle was picked). [modifier] comes first, so a
 * platform adds its own focus order or lift.
 */
@Composable
fun NumberCircle(digits:Int,size:Dp,style:CircleStyle,modifier:Modifier=Modifier,picked:Boolean=false,dim:Boolean=false,onClick:(()->Unit)?=null){
 val source=remember{MutableInteractionSource()}
 val focused by source.collectIsFocusedAsState()
 val hovered by source.collectIsHoveredAsState()
 val pressed by source.collectIsPressedAsState()
 val lit=onClick!=null&&(focused||hovered||pressed)
 val grow by animateFloatAsState(if(lit)1.08f else 1f,tween(120),label="grow")
 val fade by animateFloatAsState(if(dim)0.42f else 1f,tween(220),label="fade")
 val fill=when{picked||pressed->MygsColors.Accent;lit->MygsColors.Accent.copy(alpha=0.14f).compositeOver(MygsColors.Raised)
  style==CircleStyle.REQUESTER->MygsColors.AccentSoft;else->MygsColors.Raised}
 Box(modifier.size(size).graphicsLayer{scaleX=grow;scaleY=grow;alpha=fade}
  // The glow: the accent at 45% from the edge, gone 16 dp out (a blur's look without a blur).
  .drawBehind{if(lit){val r=this.size.minDimension/2;val out=r+16.dp.toPx()
   drawCircle(Brush.radialGradient(r/out to MygsColors.Accent.copy(alpha=0.45f),1f to Color.Transparent,center=center,radius=out),out)}}
  .then(if(onClick!=null)Modifier.clickable(source,null,onClick=onClick) else Modifier)
  .clip(CircleShape).background(fill).border(1.dp,if(lit||style==CircleStyle.REQUESTER)MygsColors.Accent else MygsColors.Line,CircleShape),
  contentAlignment=Alignment.Center){
  BasicText(digitsText(digits),style=TextStyle(fontSize=40.sp*(size/CHOICE_CIRCLE).coerceAtMost(1f),fontWeight=FontWeight.Bold,color=if(fill==MygsColors.Accent)MygsColors.OnAccent else MygsColors.Foreground))
 }
}

/**
 * The number circles' focus glow behind a pairing button of [corner] radius (grow, glow and tint, never a ring):
 * the accent at about 45% at the edge, gone 16 dp out, drawn as stacked rounded rects (no blur pass). [v] is the
 * focus progress, 0..1; the item draws its own fill over the inside.
 */
fun DrawScope.pairGlow(corner:Float,v:Float){
 val out=16.dp.toPx();val steps=16
 // Sixteen layers of 3.7% compose to 45% at the edge and thin out to nothing at 16 dp.
 for(i in 1..steps){
  val o=out*i/steps
  drawRoundRect(MygsColors.Accent.copy(alpha=0.037f*v),Offset(-o,-o),Size(size.width+2*o,size.height+2*o),CornerRadius(corner+o,corner+o))
 }
}

/** The approver's circle: 88 across with 24 between. */
val CHOICE_CIRCLE=88.dp

/** The approver's circle on a card [inside] wide: 88 wherever three and their two gaps fit, smaller on a narrow phone. */
fun choiceCircle(inside:Dp)=minOf(CHOICE_CIRCLE,(inside-48.dp)/3)

/** The requester's circle, the pick line and the time left, centred. */
@Composable
fun DigitsCard(digits:Int,to:String,secondsLeft:Int,modifier:Modifier=Modifier){
 Column(modifier,horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(12.dp)){
  NumberCircle(digits,120.dp,CircleStyle.REQUESTER)
  BasicText(pickLine(digits,to),style=TextStyle(fontSize=20.sp,color=MygsColors.Foreground,textAlign=TextAlign.Center))
  BasicText(countdown(secondsLeft),style=TextStyle(fontSize=14.sp,color=MygsColors.Muted))
 }
}

/**
 * A request, one centred column: [title], [line], the three choices as circles, [below] (the group name field), then
 * Reject drawn by [button] (label, onClick). [circle] gives each circle's platform modifier (with the circle's guarded pick, for keys): the first takes focus.
 * Once a choice is picked it fills and the other two fade while it is sent (new choices after a refusal start afresh).
 * [size] is each circle's diameter ([choiceCircle]).
 */
@Composable
fun ChoicesDialog(title:String,line:String?,choices:List<Int>,onPick:(Int?)->Unit,
 button:@Composable (label:String,onClick:()->Unit)->Unit,
 modifier:Modifier=Modifier,circle:(index:Int,pick:()->Unit)->Modifier={_,_->Modifier},gap:Dp=24.dp,
 titleStyle:TextStyle=TextStyle(fontSize=28.sp,fontWeight=FontWeight.SemiBold,color=MygsColors.Foreground),size:Dp=CHOICE_CIRCLE,
 below:@Composable ()->Unit={}){
 var picked by remember(choices){mutableStateOf<Int?>(null)}
 Column(modifier,horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(gap)){
  BasicText(title,style=titleStyle.copy(textAlign=TextAlign.Center),maxLines=2,overflow=TextOverflow.Ellipsis)
  line?.let{BasicText(it,style=TextStyle(fontSize=14.sp,color=MygsColors.Muted,textAlign=TextAlign.Center))}
  Row(horizontalArrangement=Arrangement.spacedBy(24.dp),verticalAlignment=Alignment.CenterVertically){
   choices.forEachIndexed{i,c->
    val pick={if(picked==null){picked=c;onPick(c)}}
    NumberCircle(c,size,CircleStyle.APPROVER,circle(i,pick),picked==c,picked!=null&&picked!=c,pick)
   }
  }
  below()
  button(REJECT){onPick(null)}
 }
}

/** The new group's name, filled with "Home" for the owner to keep or type over; label and text on the card's axis. */
@Composable
fun GroupNameField(value:String,onChange:(String)->Unit,modifier:Modifier=Modifier){
 Column(modifier,horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(6.dp)){
  BasicText("Group name",style=TextStyle(fontSize=14.sp,color=MygsColors.Muted,textAlign=TextAlign.Center))
  BasicTextField(value,{onChange(it.take(40))},Modifier.fillMaxWidth().clip(RoundedCornerShape(LocalControls.current.sizes.radius)).background(MygsColors.Raised).padding(12.dp),
   singleLine=true,textStyle=TextStyle(fontSize=16.sp,color=MygsColors.Foreground,textAlign=TextAlign.Center),cursorBrush=SolidColor(MygsColors.Accent))
 }
}

/** Find devices' rows, each drawn by [item]; nothing when none was found. */
@Composable
fun NearbyList(rows:List<NearbyRow>,member:Boolean,item:@Composable (NearbyItem)->Unit){
 nearbyItems(rows,member).forEach{item(it)}
}
