package app.mygs.receiver.tv

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import app.mygs.receiver.BuildConfig
import app.mygs.receiver.tv.PadKey.*
import app.mygs.ui.tr
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import app.mygs.ui.FROST_DIM
import app.mygs.ui.LAYER_DIM
import app.mygs.ui.LocalFrost

internal data class Shortcut(
 val action:String,val keys:List<PadKey>,val hold:Boolean=false,val chord:Boolean=false,val orHold:PadKey?=null,
)
internal data class ShortcutPlace(val title:String,val shortcuts:List<Shortcut>)
private fun press(action:String,vararg keys:PadKey)=Shortcut(action,keys.toList())
private fun hold(action:String,vararg keys:PadKey,chord:Boolean=false)=Shortcut(action,keys.toList(),hold=true,chord=chord)

/** Context-specific shortcuts in TvRoot, HomeRows, ShelfKeys, GamePanelTabs, NoticePanel and TvPlayer. */
internal fun shortcuts(launcher:Boolean,rtl:Boolean=false,controller:Boolean=true):List<ShortcutPlace> = buildList{
 val rowStart=if(rtl)RIGHT else LEFT
 add(ShortcutPlace(if(launcher)"Home" else "Library",buildList{
  add(press("Switch top tabs",LB,RB))
  add(press("Toggle Shortcuts",REMOTE_MENU))
  add(hold("Open Shortcuts",SELECT))
  if(launcher){
   add(press("Open Settings",START))
   add(press("Search outside Games",X))
   add(press("Toggle Notifications",SELECT))
  }
 }))
 if(launcher)add(ShortcutPlace("Apps and inputs",listOf(
  if(controller)Shortcut("Open tile menu",listOf(Y),orHold=A) else hold("Open tile menu",A),
  press("Open row tools from first app",rowStart),
  press("Reorder app",HORIZONTAL),
 )))
 add(ShortcutPlace(if(launcher)"Games row" else "Game shelf",buildList{
  add(press("Play or open game",A))
  add(press("Open game details",DOWN))
  if(launcher){
   add(press("Open row tools from first cover",rowStart))
   add(press("Open game menu",Y))
  }
 }))
 add(ShortcutPlace("Game page",listOf(
  press("Switch settings tabs",LB,RB,L2,R2),
  press("Move player",LB,RB),
 )))
 add(ShortcutPlace("Settings",listOf(
  press("Switch categories",L2,R2),
 )))
 add(ShortcutPlace("Downloads and Devices",listOf(
  hold("Finish controller test",B),
 )))
 if(launcher)add(ShortcutPlace("Notifications",listOf(
  press("Go to Dismiss",RIGHT,X),
  press("Clear all",Y),
 )))
 add(ShortcutPlace("While streaming",buildList{
  if(controller){
   add(press("Toggle play menu",GUIDE))
   add(hold("Send Guide to game",GUIDE))
   add(hold("Open play menu",SELECT,START,chord=true))
   add(press("Switch play menu tabs",LB,RB,L2,R2))
  }else{
   add(press("Open play menu",REMOTE_BACK))
   add(Shortcut("Toggle stream stats",listOf(INFO,RED),orHold=REMOTE_MENU))
  }
  add(press("Step through choices",HORIZONTAL))
 }))
}

@Composable
internal fun ShortcutsOverlay(app:TvApp){
 val frost=LocalFrost.current
 var bitmap by remember{mutableStateOf<ImageBitmap?>(null)}
 var visible by remember{mutableStateOf(false)}
 val rtl=LocalLayoutDirection.current==LayoutDirection.Rtl
 val family=app.ui.padFamily
 val controller=family!=null
 val places=remember(rtl,controller){shortcuts(BuildConfig.LAUNCHER,rtl,controller)}
 LaunchedEffect(frost){
  app.nav.shortcutsScroll.scrollTo(0)
  if(frost!=null){
   val copied=CompletableDeferred<Unit>()
   launch{try{bitmap=frost.snapshot(Tv.Background.copy(alpha=FROST_DIM).toArgb()){copied.complete(Unit)}}finally{copied.complete(Unit)}}
   withTimeoutOrNull(COPY_WAIT_MS){copied.await()}
  }
  visible=true
 }
 val title=tr("Shortcuts")
 Box(Modifier.fillMaxSize().pointerInput(Unit){detectTapGestures{}}){
  if(visible){
   Canvas(Modifier.fillMaxSize()){
    val frame=bitmap
    if(frame==null)drawRect(Tv.Background.copy(alpha=LAYER_DIM))
    else drawImage(frame,dstSize=IntSize(size.width.toInt(),size.height.toInt()),filterQuality=FilterQuality.Low)
   }
   Column(Modifier.fillMaxSize().padding(horizontal=Tv.SafeX+24.dp,vertical=Tv.SafeY+16.dp)
    .semantics{paneTitle=title}){
    Txt("Shortcuts",Tv.ItemTitle,Modifier.semantics{heading()})
    Spacer(Modifier.height(12.dp))
    BoxWithConstraints(Modifier.weight(1f).fillMaxWidth()){
     val split=if(BuildConfig.LAUNCHER)3 else 2
     val columns=if(maxWidth>=680.dp)listOf(places.take(split),places.drop(split)) else listOf(places)
     Row(Modifier.fillMaxWidth().verticalScroll(app.nav.shortcutsScroll),horizontalArrangement=Arrangement.spacedBy(24.dp)){
      for(column in columns)Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(8.dp)){
       for(place in column)ShortcutGroup(place,family)
      }
     }
    }
   }
  }
 }
}

@Composable
private fun ShortcutGroup(place:ShortcutPlace,family:String?){
 Column{
  Txt(place.title,Tv.ScreenTitle,Modifier.padding(bottom=4.dp).semantics{heading()})
  for(shortcut in place.shortcuts)Row(Modifier.heightIn(min=24.dp),verticalAlignment=Alignment.CenterVertically,
   horizontalArrangement=Arrangement.spacedBy(4.dp)){
   if(shortcut.hold)Txt("Hold",Tv.Hint)
   shortcut.keys.forEachIndexed{i,key->
    if(i>0)Txt(if(shortcut.chord)"+" else "/",Tv.Hint)
    PadGlyph(key,family)
   }
   shortcut.orHold?.let{
    Txt("/",Tv.Hint)
    Txt("Hold",Tv.Hint)
    PadGlyph(it,family)
   }
   Txt(shortcut.action,Tv.Row,Modifier.padding(start=6.dp).weight(1f))
  }
 }
}
