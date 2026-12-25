package app.mygs.phone

import app.mygs.ui.tr
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import app.mygs.ui.MygsColors
import app.mygs.ui.Cue
import app.mygs.ui.tap
import app.mygs.ui.LocalRowFill
import app.mygs.ui.SettingMenuHost

/**
 * A sheet [width] wide at the right over a screen (Filter & sort, the game panel, Variants). A tap
 * outside runs [onClose]; taps inside stay in it, and so does a controller's focus. Back and B
 * reach it through [PhoneNav.back]. Upright it is a page of its own with its [title] ([SheetPage]); [name]: the title is a name.
 */
@Composable
fun RightSheet(onClose:()->Unit,width:Dp=300.dp,title:String="",name:Boolean=false,content:@Composable BoxScope.()->Unit){
 if(LocalUpright.current)return SheetPage(title,name,onClose,content)
 val nav=LocalPhone.current.nav
 // Open, LB and RB leave the tab alone and the screen behind does not take focus back (as the TV's side panel).
 DisposableEffect(Unit){nav.sheets++;onDispose{nav.sheets--}}
 FrostedPage(Modifier.tap(Cue.BACK,onClose)){
  Box(Modifier.align(Alignment.CenterEnd).fillMaxHeight().width(width).padding(vertical=6.dp)
   .solid(SHEET_EDGE)
   .pointerInput(Unit){detectTapGestures{}}.focusProperties{onExit={cancelFocusChange()}}.focusGroup(),content=content)
 }
}

/** A sheet's own title, over its rows; upright its page has it already. */
@Composable
fun SheetTitle(text:String,modifier:Modifier=Modifier){if(!LocalUpright.current)BasicText(text,modifier,style=Phone.ScreenTitle,maxLines=1,overflow=TextOverflow.Ellipsis)}

/** A row's ground on an upright page: over a game's blurred picture it lets it through. */
@Composable
internal fun pageFill()=if(LocalPhone.current.nav.top is Route.Game)Color.White.copy(alpha=0.09f) else MygsColors.Surface

@Composable
fun SheetSection(text:String,modifier:Modifier=Modifier)=BasicText(text,style=Phone.Caption,modifier=modifier.padding(start=8.dp,top=8.dp))

/** One sheet row: label left, [end] right. Without [onClick] it is read only but still takes focus, so the sheet scrolls to it. */
@Composable
fun SheetRow(label:String,onClick:(()->Unit)?,modifier:Modifier=Modifier,ink:Color=MygsColors.Foreground,end:@Composable ()->Unit={}){
 val upright=LocalUpright.current
 // Upright, on a page of its own, a row has a ground, as the setting rows have.
 val ground=if(upright)Modifier.background(pageFill()).padding(horizontal=6.dp) else Modifier
 Row(modifier.fillMaxWidth().then(if(upright)Modifier.padding(vertical=2.dp) else Modifier).height(if(upright)48.dp else Phone.RowHeight).phoneFocus(onClick,grow=0.02f).clip(RoundedCornerShape(Phone.ControlRadius)).then(ground).padding(horizontal=8.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
  BasicText(label,Modifier.weight(1f),style=Phone.Row.copy(color=ink),maxLines=1,overflow=TextOverflow.Ellipsis)
  end()
 }
}

/** A row with a value on its right; [onClick] when it does something. */
@Composable
fun ValueRow(label:String,value:String,modifier:Modifier=Modifier,onClick:(()->Unit)?=null)=SheetRow(label,onClick,modifier){
 BasicText(value,Modifier.width(140.dp),style=Phone.Caption.copy(textAlign=TextAlign.End),maxLines=1,overflow=TextOverflow.Ellipsis)
}

/**
 * A panel for Filter & sort or the game page's More: a [RightSheet] holding the shared setting
 * controls on raised rows, their lists opening over the sheet ([SettingMenuHost]; Back closes a list first
 * through [PhoneNav.menuClose]). [tabs] are a rail at its left, touch only, which scrolls; upright a row at its top.
 */
@Composable
fun PanelSheet(onClose:()->Unit,width:Dp,title:String,name:Boolean=false,tabs:List<StripTab> = emptyList(),content:@Composable ColumnScope.()->Unit)=RightSheet(onClose,width,title,name){
 SettingMenuHost(Modifier.fillMaxSize()){
  val upright=LocalUpright.current
  val fill=if(upright)pageFill() else MygsColors.Raised
  CompositionLocalProvider(LocalRowFill provides fill){
   if(upright)Column(Modifier.fillMaxSize()){
    if(tabs.isNotEmpty())TabStrip(tabs,Modifier.padding(horizontal=12.dp))
    Column(Modifier.weight(1f).fillMaxWidth(),content=content)
   }
   else Row(Modifier.fillMaxSize()){
    if(tabs.isNotEmpty()){
     BoxWithConstraints(Modifier.width(RAIL_WIDTH).fillMaxHeight()){
      val tab=railTab(maxHeight,tabs.size)
      Column(Modifier.verticalScroll(rememberScrollState()).padding(RAIL_PAD),verticalArrangement=Arrangement.spacedBy(RAIL_GAP)){tabs.forEach{t->androidx.compose.runtime.key(t.key){RailTab(t.icon,t.label,t.selected,height=tab,onTap=t.tap)}}}
     }
     Box(Modifier.width(1.dp).fillMaxHeight().padding(vertical=12.dp).background(MygsColors.Line))
    }
    Column(Modifier.weight(1f).fillMaxHeight(),content=content)
   }
  }
 }
}
/** A panel rail's width: one [RailTab] and its padding. */
val RAIL_WIDTH=56.dp

/**
 * One panel tab in a rail: its icon, and its name under it when [named]; the open one is tinted and scrolled into
 * view. Touch only: LB/RB (and LT/RT) switch tabs, so a controller's focus never lands here.
 */
@Composable
fun RailTab(icon:Int,label:String,selected:Boolean,named:Boolean=false,height:Dp=RAIL_TAB,onTap:()->Unit){
 val view=remember{BringIntoViewRequester()}
 LaunchedEffect(selected){if(selected)view.bringIntoView()}
 val ink=if(selected)MygsColors.Foreground else MygsColors.Muted
 Column(Modifier.fillMaxWidth().height(height).bringIntoViewRequester(view).semantics{contentDescription=tr(label)}.clip(RoundedCornerShape(Phone.ControlRadius))
  .background(if(selected)MygsColors.AccentSoft else Color.Transparent).focusProperties{canFocus=false}.tap(null,onTap),
  horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.Center){
  Image(painterResource(icon),null,Modifier.size(18.dp),colorFilter=ColorFilter.tint(ink))
  if(named)BasicText(label,style=Phone.Hint.copy(color=ink,fontWeight=if(selected)FontWeight.SemiBold else FontWeight.Normal),maxLines=1)
 }
}
private val RAIL_TAB=40.dp
private val RAIL_GAP=2.dp
private val RAIL_PAD=6.dp
/** A tab's height in a rail [height] tall: 40 dp when all [count] fit, else a little taller, so the last one in sight is cut in half and shows there are more. */
internal fun railTab(height:Dp,count:Int):Dp{
 val step=RAIL_TAB+RAIL_GAP
 if(step*count-RAIL_GAP+RAIL_PAD*2<=height)return RAIL_TAB
 val room=height-RAIL_PAD
 return room/((room/step-0.5f).toInt()+0.5f)-RAIL_GAP
}
