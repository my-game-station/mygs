package app.mygs.phone.controllers

import app.mygs.phone.PageTop
import app.mygs.phone.LocalUpright
import app.mygs.phone.EntryFocus
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import app.mygs.ui.BasicText
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import app.mygs.core.pads.DRIFT_LIMIT
import app.mygs.core.pads.FAMILY_NAMES
import app.mygs.core.pads.PadButton
import app.mygs.core.pads.PadReading
import app.mygs.core.pads.PadTest
import app.mygs.core.pads.RUMBLE_PATTERNS
import app.mygs.core.pads.circularity
import app.mygs.core.pads.finishKey
import app.mygs.core.pads.padFeatures
import app.mygs.core.pads.shortNames
import app.mygs.core.pads.sticksVerdict
import app.mygs.core.pads.testButtons
import app.mygs.core.pads.triggersVerdict
import app.mygs.ui.ChoiceRow
import app.mygs.ui.SettingMenuHost
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.Route
import app.mygs.phone.phoneFocus
import app.mygs.ui.MygsColors
import app.mygs.ui.LocalLights
import app.mygs.ui.PAD_ART_RATIO
import app.mygs.ui.PAD_LIGHTS
import app.mygs.ui.PadArt
import app.mygs.ui.StickPlot
import app.mygs.ui.localPadFamily
import app.mygs.ui.rumbleLocal
import kotlinx.coroutines.delay
import java.util.Locale

/**
 * The live test of a controller attached to the phone, as the TV's: the model
 * drawn live, the buttons pressed at least once, sticks with drift and circularity, trigger
 * travel, rumble and the light. Start test captures the controller under test whole (the activity
 * feeds [PhoneApp.padMonitor]); holding its B (Circle) finishes, and it navigates again.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun PadTestPage(app:PhoneApp,pad:Route.PadTest){
 val id=pad.deviceId
 val family=remember(id){localPadFamily(id)}
 var test by remember{mutableStateOf(PadTest())}
 var shown by remember{mutableStateOf(PadReading())}
 var light by remember{mutableStateOf(PAD_LIGHTS[0].value)}
 val lights=remember(id){LocalLights.open(id)}
 val canLight=padFeatures(family).light&&lights!=null
 val monitor=app.padMonitor
 val first=remember{FocusRequester()}
 val hold=remember<(Int)->Unit>(id){{i->if(i==PadButton.EAST){monitor.finish();app.post{runCatching{first.requestFocus()}}}}}
 // The monitor is this page's while it holds [hold]: a page still fading out leaves a newer one's monitor alone.
 DisposableEffect(id){
  monitor.deviceId=id;monitor.onHold=hold
  onDispose{if(monitor.onHold===hold)monitor.reset()}
 }
 SideEffect{if(monitor.onHold===hold)monitor.test=test}
 DisposableEffect(lights){if(canLight)lights?.color(light);onDispose{lights?.close()}}
 LaunchedEffect(Unit){while(true){shown=monitor.reading;delay(100)}}
 val live={monitor.reading}
 val names=shortNames(family)
 val checklist=testButtons(family,extras=false)
 EntryFocus(first)

 @Composable fun Look(modifier:Modifier)=Column(modifier.padding(12.dp),verticalArrangement=Arrangement.spacedBy(6.dp)){
   Row(verticalAlignment=Alignment.Bottom,horizontalArrangement=Arrangement.spacedBy(8.dp)){
    BasicText(FAMILY_NAMES[family]?:"Controller",style=Phone.ScreenTitle)
    BasicText(pad.name,Modifier.weight(1f),style=Phone.Caption,maxLines=1)
    BasicText(if(monitor.capturing)"Live" else "Ready",style=Phone.Caption.copy(color=if(monitor.capturing)MygsColors.Ok else MygsColors.Muted))
   }
   PadArt(family,Modifier.fillMaxWidth().aspectRatio(PAD_ART_RATIO).clip(RoundedCornerShape(Phone.CardRadius)).background(MygsColors.Surface).padding(8.dp),
    reading=live,tested={test.tested},light={if(!canLight)null else if(light<0)Color.Transparent else Color(0xFF000000.toInt() or light)})
   Checklist(checklist,names,shown,test)
 }
 @Composable fun Tests(modifier:Modifier)=Column(modifier.padding(12.dp),verticalArrangement=Arrangement.spacedBy(8.dp)){
   Card("Sticks",sticksVerdict(test)){
    FlowRow(horizontalArrangement=Arrangement.spacedBy(12.dp),verticalArrangement=Arrangement.spacedBy(8.dp)){for(n in 0..1)StickBlock(n,test,live,shown)}
   }
   Card("Triggers",triggersVerdict(test)){for(n in 0..1)TriggerRow(names[PadButton.LT+n],n,test,shown)}
   Chip("Start test",Modifier.focusRequester(first)){test=PadTest();monitor.start()}
   BasicText("Rumble",Modifier.padding(start=4.dp),style=Phone.Caption)
   FlowRow(horizontalArrangement=Arrangement.spacedBy(6.dp),verticalArrangement=Arrangement.spacedBy(6.dp)){
    RUMBLE_PATTERNS.forEach{(name,steps)->Chip(name,Modifier){rumbleLocal(id,steps)}}
    Chip("Reset",Modifier){test=PadTest()}
   }
   if(canLight)ChoiceRow("Light",PAD_LIGHTS,light,{light=it;lights?.color(it)})
   BasicText(if(monitor.capturing)"Hold ${finishKey(family)} to finish" else "",Modifier.padding(start=4.dp),style=Phone.Hint)
 }
 // Upright one under the other, scrolling as one. The Light row's list opens over the tests.
 if(LocalUpright.current)SettingMenuHost(Modifier.fillMaxSize()){
  Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())){
   PageTop("Controller",onBack={app.back()},modifier=Modifier.padding(horizontal=4.dp));Look(Modifier.fillMaxWidth());Tests(Modifier.fillMaxWidth())
  }
 }
 else Row(Modifier.fillMaxSize().padding(vertical=8.dp),horizontalArrangement=Arrangement.spacedBy(12.dp)){
  Look(Modifier.width(300.dp).fillMaxHeight().verticalScroll(rememberScrollState()))
  SettingMenuHost(Modifier.weight(1f).fillMaxHeight()){Tests(Modifier.fillMaxSize().verticalScroll(rememberScrollState()))}
 }
}

@Composable
private fun Chip(label:String,modifier:Modifier,onClick:()->Unit){
 Row(modifier.height(36.dp).phoneFocus(onClick).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).padding(horizontal=12.dp),verticalAlignment=Alignment.CenterVertically){
  BasicText(label,style=Phone.Row)
 }
}

/** One measuring card: title and what it found so far, then its content. */
@Composable
private fun Card(title:String,verdict:String,content:@Composable ()->Unit){
 Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(Phone.CardRadius)).background(MygsColors.Surface).padding(10.dp),verticalArrangement=Arrangement.spacedBy(6.dp)){
  Row{
   BasicText(title,style=Phone.Row.copy(fontWeight=FontWeight.SemiBold));Spacer(Modifier.weight(1f))
   BasicText(verdict,style=Phone.Caption.copy(color=when(verdict){"Not tested"->MygsColors.Muted;"Possible drift","Stops short of 100%"->MygsColors.Warn;else->MygsColors.Ok}))
  }
  content()
 }
}

/** Buttons pressed at least once: a bar each, green once pressed, accent while held. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Checklist(buttons:List<Int>,names:List<String>,r:PadReading,test:PadTest){
 Row{
  BasicText("Buttons pressed",style=Phone.Caption);Spacer(Modifier.weight(1f))
  BasicText("${test.testedCount(buttons)} / ${buttons.size}",style=Phone.Caption.copy(color=MygsColors.Foreground,fontWeight=FontWeight.SemiBold))
 }
 FlowRow(horizontalArrangement=Arrangement.spacedBy(4.dp),verticalArrangement=Arrangement.spacedBy(4.dp)){
  buttons.forEach{i->
   val on=(r.buttons.getOrNull(i)?:0f)>0.5f
   Column(Modifier.width(30.dp),horizontalAlignment=Alignment.CenterHorizontally){
    Spacer(Modifier.fillMaxWidth().height(5.dp).clip(RoundedCornerShape(3.dp)).background(if(on)MygsColors.Accent else if(test.tested[i])MygsColors.Ok else MygsColors.Line))
    BasicText(names[i],style=Phone.Hint.copy(color=if(test.tested[i])MygsColors.Foreground else MygsColors.Muted),maxLines=1)
   }
  }
 }
}

@Composable
private fun StickBlock(n:Int,test:PadTest,live:()->PadReading,shown:PadReading){
 val s=test.sticks[n]
 Row(horizontalArrangement=Arrangement.spacedBy(8.dp),verticalAlignment=Alignment.CenterVertically){
  StickPlot(n,test,live,Modifier.size(72.dp).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Background))
  Column(verticalArrangement=Arrangement.spacedBy(1.dp)){
   BasicText(if(n==0)"Left" else "Right",style=Phone.Caption)
   BasicText("%.2f, %.2f".format(Locale.ROOT,shown.axes[n*2],shown.axes[n*2+1]),style=Phone.Row.copy(fontWeight=FontWeight.SemiBold,fontFamily=FontFamily.Monospace))
   BasicText("Error "+(circularity(s)?.let{"%.1f%%".format(Locale.ROOT,it*100)}?:"-"),style=Phone.Hint)
   val drift=s.drift
   BasicText("Drift "+(drift?.let{"%.3f".format(Locale.ROOT,it)}?:"-"),style=Phone.Hint.copy(color=when{drift==null->MygsColors.Muted;drift>DRIFT_LIMIT->MygsColors.Warn;else->MygsColors.Ok}))
  }
 }
}

@Composable
private fun TriggerRow(name:String,n:Int,test:PadTest,shown:PadReading){
 val t=test.triggers[n];val v=shown.buttons[PadButton.LT+n].coerceIn(0f,1f)
 fun pct(x:Float)="${(x*100).toInt()}%"
 Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
  BasicText(name,Modifier.width(28.dp),style=Phone.Row.copy(fontWeight=FontWeight.SemiBold))
  Canvas(Modifier.weight(1f).height(8.dp).clip(RoundedCornerShape(4.dp)).background(MygsColors.Background)){
   drawRect(MygsColors.Accent,size=Size(size.width*v,size.height))
   if(t.peak>0)drawRect(MygsColors.Warn,Offset(size.width*t.peak-2f,0f),Size(2f,size.height))
  }
  BasicText(pct(v),Modifier.width(36.dp),style=Phone.Caption)
  BasicText("Peak ${if(t.peak>0)pct(t.peak) else "-"}",style=Phone.Hint)
 }
}
