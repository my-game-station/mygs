package app.mygs.phone.controllers

import app.mygs.phone.PageTop
import app.mygs.phone.LocalUpright
import app.mygs.phone.EntryFocus
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import app.mygs.ui.BasicText
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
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
import app.mygs.ui.LocalPadTest
import app.mygs.ui.PadChecklist
import app.mygs.ui.PadStick
import app.mygs.ui.PadTestCard
import app.mygs.ui.PadTestSizes
import app.mygs.ui.PadTrigger
import app.mygs.ui.localPadFamily
import app.mygs.ui.rumbleLocal

private val PHONE_TEST=PadTestSizes(cardPad=10.dp,cardTitle=Phone.Row.copy(fontWeight=FontWeight.SemiBold),key=30.dp,keysTop=0.dp,keyRows=4.dp,stick=72.dp,stickLines=1.dp,gap=8.dp,
 figure=Phone.Row.copy(fontWeight=FontWeight.SemiBold,fontFamily=FontFamily.Monospace),note=Phone.Hint,bar=8.dp,name=28.dp,travel=Phone.Caption,travelWidth=36.dp,none="-",release=false)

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
 LocalPadTest(monitor,id,test,first,app.post){shown=it}
 DisposableEffect(lights){if(canLight)lights?.color(light);onDispose{lights?.close()}}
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
   PadChecklist(checklist,names,shown,test,PHONE_TEST)
 }
 @Composable fun Tests(modifier:Modifier)=Column(modifier.padding(12.dp),verticalArrangement=Arrangement.spacedBy(8.dp)){
   PadTestCard("Sticks",sticksVerdict(test),PHONE_TEST){
    FlowRow(horizontalArrangement=Arrangement.spacedBy(12.dp),verticalArrangement=Arrangement.spacedBy(8.dp)){for(n in 0..1)PadStick(n,test,live,shown,PHONE_TEST)}
   }
   PadTestCard("Triggers",triggersVerdict(test),PHONE_TEST){for(n in 0..1)PadTrigger(names[PadButton.LT+n],n,test,shown,PHONE_TEST)}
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
  BasicText(label,style=Phone.Button.copy(fontWeight=FontWeight.Normal))
 }
}
