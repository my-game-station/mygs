package app.mygs.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.takeOrElse
import app.mygs.core.asks.AskChoice
import app.mygs.core.asks.AskRole
import app.mygs.core.asks.HostAsk
import app.mygs.core.panel.isVisible
import app.mygs.core.settings.AppLanguage

// A host's question as the TV and the phone both draw it: the card a toast and the notifications list
// show, and what stands in the window that asks it. Each app draws the frames, says where they sit and moves the focus.

/** One button of a card. [filled]: the default answer, in the accent. */
class CardButton(val label:String,val filled:Boolean=false,val run:()->Unit)

/** What a question's card says: its title, or where it is answered when this app cannot. */
fun askTitle(a:HostAsk)=a.ask.question?.title?:if(a.ask.onHost)"Continue on ${a.host}" else "Open on ${a.host}"
/** The game and the host that ask. */
fun askFrom(a:HostAsk)=listOfNotNull(a.ask.gameTitle,a.host).joinToString(" · ")

/** A card's buttons: its two answers where they fit, else Open; none for a question answered on its host. [fill] shows the default in the accent. */
fun askButtons(a:HostAsk,fill:Boolean,open:()->Unit,answer:(String)->Unit):List<CardButton>{
 val q=a.ask.question?:return emptyList()
 return if(!a.ask.inPlace)listOf(CardButton("Open",run=open))
  else q.choices.mapIndexed{i,c->CardButton(c.label,fill&&i==q.first){answer(c.id)}}
}
fun joinButtons(open:()->Unit)=listOf(CardButton("Open",run=open))

/** How long ago [time] (unix ms) was, in the app's language and its digits: "now", "5m ago". */
fun ageText(time:Long,now:Long):String{
 val f=android.icu.text.RelativeDateTimeFormatter.getInstance(android.icu.util.ULocale("${AppLanguage.tag}-u-nu-latn"),null,
  android.icu.text.RelativeDateTimeFormatter.Style.NARROW,android.icu.text.DisplayContext.CAPITALIZATION_NONE)
 val minutes=((now-time)/60_000).coerceAtLeast(0)
 fun ago(n:Long,unit:android.icu.text.RelativeDateTimeFormatter.RelativeUnit)=f.format(n.toDouble(),android.icu.text.RelativeDateTimeFormatter.Direction.LAST,unit)
 return when{
  minutes<1->f.format(android.icu.text.RelativeDateTimeFormatter.Direction.PLAIN,android.icu.text.RelativeDateTimeFormatter.AbsoluteUnit.NOW)
  minutes<60->ago(minutes,android.icu.text.RelativeDateTimeFormatter.RelativeUnit.MINUTES)
  minutes<24*60->ago(minutes/60,android.icu.text.RelativeDateTimeFormatter.RelativeUnit.HOURS)
  else->ago(minutes/(24*60),android.icu.text.RelativeDateTimeFormatter.RelativeUnit.DAYS)
 }
}

/** How a card and its buttons are drawn, the phone's by default. [lines]: a longer answer goes on to another line, its neighbour as tall. */
class AskLook(val card:Color=MygsColors.Raised,val button:Color=MygsColors.Line,val edge:BorderStroke=BorderStroke(1.dp,MygsColors.Accent.copy(alpha=0.7f)),
 val pad:Dp=12.dp,val gap:Dp=10.dp,val buttonHeight:Dp=Dp.Unspecified,val lines:Int=1)

/**
 * The card of what waits for an answer, the same in the toast and in the list: who asks and when, the title, why the
 * last answer was not taken ([error]), and [buttons] side by side. [button] adds each one's focus; [hint] stands at the
 * end of the first line (the controller's mark on a toast). [busy]: an answer is on its way. [picture] stands before the text.
 */
@Composable
fun AskCard(from:String,age:String?,title:String,buttons:List<CardButton>,modifier:Modifier=Modifier,error:String?=null,busy:Boolean=false,
 button:(Int)->Modifier={Modifier},hint:(@Composable RowScope.()->Unit)?=null,picture:(@Composable ()->Unit)?=null,look:AskLook=AskLook()){
 val z=LocalControls.current.sizes;val shape=RoundedCornerShape(z.cardRadius);val own=LocalAskButton.current
 Column(modifier.fillMaxWidth().clip(shape).background(look.card).border(look.edge,shape).padding(look.pad),
  verticalArrangement=Arrangement.spacedBy(look.gap)){
  val text=@Composable{modifier:Modifier->Column(modifier,verticalArrangement=Arrangement.spacedBy(3.dp)){
   if(from.isNotEmpty()||age!=null||hint!=null)Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
    Row(Modifier.weight(1f),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
     if(from.isNotEmpty())CText(from,z.caption.copy(color=MygsColors.Accent,fontWeight=FontWeight.SemiBold),Modifier.weight(1f,fill=false))
     if(age!=null)CText(if(from.isEmpty())age else "· $age",z.caption)
    }
    hint?.invoke(this)
   }
   CText(title,z.row.copy(fontWeight=FontWeight.SemiBold),maxLines=4)
   error?.let{CText(it,z.caption.copy(color=MygsColors.Warn),maxLines=2)}
  }}
  if(picture==null)text(Modifier) else Row(horizontalArrangement=Arrangement.spacedBy(look.gap)){picture();text(Modifier.weight(1f))}
  val tall=look.lines>1
  if(buttons.isNotEmpty())Row(Modifier.then(if(tall)Modifier.height(IntrinsicSize.Min) else Modifier).faded(busy),horizontalArrangement=Arrangement.spacedBy(12.dp)){
   buttons.forEachIndexed{i,b->
    val place=button(i).weight(1f).then(if(tall)Modifier.fillMaxHeight() else Modifier);val press={if(!busy)b.run()}
    if(own!=null)own(b.label,place,b.filled,false,look.button,press)
    else AskButton(b.label,place,if(b.filled)MygsColors.Accent else look.button,if(b.filled)MygsColors.OnAccent else MygsColors.Foreground,look.lines,look.buttonHeight,onClick=press)
   }
  }
 }
}

/** An answer is on its way. Drawn without a layer of its own: that would cut the focus ring, which stands outside the buttons. */
private fun Modifier.faded(busy:Boolean)=graphicsLayer{alpha=if(busy)0.5f else 1f;compositingStrategy=CompositingStrategy.ModulateAlpha}

@Composable
private fun AskButton(label:String,modifier:Modifier,fill:Color,ink:Color,lines:Int,height:Dp=Dp.Unspecified,onClick:()->Unit){
 val c=LocalControls.current;val z=c.sizes
 Box(c.focus(modifier,onClick,z.radius,0.02f,Cue.CONFIRM).clip(RoundedCornerShape(z.radius)).background(fill).heightIn(min=height.takeOrElse{z.rowHeight}).padding(horizontal=8.dp,vertical=4.dp),
  contentAlignment=Alignment.Center){CText(label,z.row.copy(fontFamily=MygsFonts.Text,color=ink,fontWeight=FontWeight.SemiBold,textAlign=TextAlign.Center),maxLines=lines)}
}

/**
 * An app's own button for an answer in a question: its words, the modifier with its place, size and first focus, whether it
 * is the one the question opens on, whether it is dangerous, its fill at rest on what it stands on, and its press. Null (MyGS TV): [AskButton] with its fill. The
 * launcher's and the phone's fill follows focus.
 */
val LocalAskButton=staticCompositionLocalOf<(@Composable (label:String,modifier:Modifier,main:Boolean,danger:Boolean,rest:Color,onClick:()->Unit)->Unit)?>{null}

/** Two short answers stand side by side; more or longer ones take a row each. */
internal fun besideEachOther(choices:List<AskChoice>)=choices.size==2&&choices.all{it.label.length<=BESIDE&&!it.locked}
private const val BESIDE=28

/**
 * What stands in a question's window: [picture] (the game's cover), who asks, the title and its line, what to fill in,
 * then the answers. The default is in the accent, a dangerous one red, a locked one says where to do it. [first] goes on
 * the default answer, never on a dangerous one. [close] draws a close mark for a finger; a controller closes with B.
 * [centred]: the TV's card, the title first and who asks last, all on its axis and without a picture; beside a dangerous
 * answer the default is plain, and a locked one takes no focus.
 */
@Composable
fun QuestionContent(a:HostAsk,first:FocusRequester,error:String?,busy:Boolean,close:(()->Unit)?=null,picture:(@Composable ()->Unit)?=null,
 title:TextStyle=LocalControls.current.sizes.infoTitle,centred:Boolean=false,answer:(String,Map<String,Any?>)->Unit){
 val z=LocalControls.current.sizes
 val q=a.ask.question
 // What was typed stays while the same revision shows.
 val values=remember(a.key,a.ask.revision){mutableStateMapOf<String,Any?>()}
 val safe=q?.first?:-1
 val own=LocalAskButton.current
 CompositionLocalProvider(LocalRowFill provides MygsColors.Raised){
  Column(if(safe<0)Modifier.focusRequester(first).focusable() else Modifier,verticalArrangement=Arrangement.spacedBy(if(centred)CENTRED_GAP else 12.dp)){
   if(centred)Column(Modifier.fillMaxWidth(),verticalArrangement=Arrangement.spacedBy(8.dp)){
    @Composable fun Line(text:String,style:TextStyle,lines:Int)=CText(text,style.copy(textAlign=TextAlign.Center),Modifier.fillMaxWidth(),lines)
    val text=askTitle(a)
    Line(text,if(text.length>LONG_TITLE)z.infoTitle else title,4)
    q?.body?.let{Line(it,z.row,5)}
    Line(askFrom(a),z.row.copy(color=MygsColors.Muted),1)
    error?.let{Line(it,z.row.copy(color=MygsColors.Warn),2)}
   }
   else Row(horizontalArrangement=Arrangement.spacedBy(12.dp)){
    picture?.invoke()
    Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(3.dp)){
     CText(askFrom(a),z.caption)
     val text=askTitle(a)
     CText(text,if(text.length>LONG_TITLE)z.section else title,maxLines=4)
     q?.body?.let{CText(it,z.caption,maxLines=5)}
     error?.let{CText(it,z.caption.copy(color=MygsColors.Warn),maxLines=2)}
    }
    if(close!=null)Box(Modifier.size(36.dp).semantics{contentDescription=tr("Close")}.focusProperties{canFocus=false}.tap(Cue.BACK,close),contentAlignment=Alignment.TopEnd){SettingIcon(R.drawable.ic_x,18.dp)}
   }
   if(q!=null){
    fun value(id:String,served:Any?)=if(id in values)values[id] else served
    val now=q.items.associate{it.id to value(it.id,it.value)}
    q.items.filter{it.isVisible(now)}.forEach{item->key(item.id){QuestionItemRow(item.copy(value=now[item.id])){values[item.id]=it}}}
    @Composable fun One(i:Int,c:AskChoice,modifier:Modifier){
     val focused=if(i==safe)modifier.focusRequester(first) else modifier
     // Beside a dangerous answer the TV's default is plain: two loud buttons would compete.
     val filled=i==safe&&!(centred&&q.choices.any{it.role==AskRole.DANGER})
     if(c.locked&&centred)Row(modifier.clip(RoundedCornerShape(z.radius)).background(MygsColors.Raised.copy(alpha=0.45f)).heightIn(min=CENTRED_BUTTON).padding(horizontal=16.dp,vertical=4.dp),
      verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(10.dp,Alignment.CenterHorizontally)){
      CText(c.label,z.row.copy(fontFamily=MygsFonts.Text,color=MygsColors.Muted,fontWeight=FontWeight.SemiBold,textAlign=TextAlign.Center),Modifier.weight(1f,fill=false),2)
      CText("Do this on ${a.host}",z.caption)
     }
     else if(c.locked)LockedRow(c.label,"Do this on ${a.host}",focused)
     else{
      val press={if(!busy)answer(c.id,values.toMap())}
      if(own!=null)own(c.label,focused,i==safe,c.role==AskRole.DANGER,MygsColors.Raised,press)
      else AskButton(c.label,focused,when{c.role==AskRole.DANGER->MygsColors.DangerFill;filled->MygsColors.Accent;else->MygsColors.Raised},
       if(filled)MygsColors.OnAccent else MygsColors.Foreground,2,if(centred)CENTRED_BUTTON else Dp.Unspecified,onClick=press)
     }
    }
    val rows=Modifier.faded(busy)
    if(besideEachOther(q.choices))Row(if(centred)rows.height(IntrinsicSize.Min) else rows,horizontalArrangement=Arrangement.spacedBy(12.dp)){
     q.choices.forEachIndexed{i,c->One(i,c,Modifier.weight(1f).then(if(centred)Modifier.fillMaxHeight() else Modifier))}
    }
    else Column(rows,verticalArrangement=Arrangement.spacedBy(8.dp)){q.choices.forEachIndexed{i,c->One(i,c,Modifier.fillMaxWidth())}}
   }
  }
 }
}
/** A longer title takes the smaller size, so four lines hold the longest one (120 characters). */
private const val LONG_TITLE=60
private val CENTRED_GAP=24.dp
private val CENTRED_BUTTON=44.dp
