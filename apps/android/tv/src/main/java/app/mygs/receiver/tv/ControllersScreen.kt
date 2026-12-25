package app.mygs.receiver.tv

import android.os.Build
import android.os.SystemClock
import android.os.VibrationEffect
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import app.mygs.receiver.PadBit
import app.mygs.receiver.PadDevice
import app.mygs.receiver.PadProfile
import app.mygs.receiver.PadState
import app.mygs.receiver.padDevice
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.util.Locale
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import app.mygs.core.pads.*
import app.mygs.core.settings.*
import app.mygs.core.stream.*
import app.mygs.ui.*
import app.mygs.receiver.BuildConfig


/** A controller's model as a still icon, for a tile. */
@Composable
fun PadIcon(family:String,modifier:Modifier)=PadArt(family,modifier,labels=false)


private val PLAYERS=listOf(Choice(0,"Off"))+(1..4).map{Choice(it,"$it")}
private val EFFECTS=listOf(Choice("off","Off"),Choice("resistance","Resistance"),Choice("weapon","Trigger"),Choice("vibrate","Vibrate"))
private fun rgb(c:Int)=listOf(c shr 16 and 255,c shr 8 and 255,c and 255)

/**
 * The controller test page: the controller drawn as its model, live, with a
 * checklist of buttons pressed at least once and the raw values; sticks with drift and
 * circularity; trigger travel; rumble; and lights, player lights and adaptive triggers on the
 * controllers that have them.
 */
@Composable
fun PadTestScreen(app:TvApp,pad:PadRef){
 val local=pad is PadRef.Local
 val family=remember(pad){if(pad is PadRef.Local)localPadFamily(pad.deviceId) else (pad as PadRef.Remote).family}
 var test by remember{mutableStateOf(PadTest())}
 /** What the text shows: every reading from a host, sampled ten times a second from a local controller. */
 var shown by remember{mutableStateOf(PadReading())}
 var problem by remember{mutableStateOf<String?>(null)}
 var waiting by remember{mutableStateOf(!local)}
 var light by remember{mutableStateOf(PAD_LIGHTS[0].value)}
 val scope=rememberCoroutineScope()
 val lifecycle=LocalLifecycleOwner.current.lifecycle
 val lights=remember(pad){(pad as? PadRef.Local)?.let{LocalLights.open(it.deviceId)}}
 var rumbling by remember{mutableStateOf<Job?>(null)}
 val start=remember{FocusRequester()}
 val capturing=local&&app.padMonitor.capturing
 fun send(body:JSONObject){if(pad is PadRef.Remote)app.model.submit{app.model.feature(pad.hostId,"POST","/mygs/v1/controllers/${pad.padId}/test",body)}}
 fun rumble(steps:List<Triple<Float,Float,Int>>){
  if(pad is PadRef.Local)return rumbleLocal(pad.deviceId,steps)
  rumbling?.cancel()
  rumbling=scope.launch{for((low,high,ms) in steps){send(JSONObject().put("rumble",JSONArray(listOf(low.toDouble(),high.toDouble(),ms))));delay(ms.toLong())}}
 }
 fun setLight(c:Int){light=c;if(lights!=null)lights.color(c) else send(JSONObject().put("light",JSONArray(if(c<0)listOf(0,0,0) else rgb(c))))}
 val features=padFeatures(family)
 val canLight=features.light&&(!local||lights!=null)
 when(pad){
  is PadRef.Local->{
   val monitor=app.padMonitor
   // Holding East (Circle or B) finishes the test: the controller navigates again, from Start test.
   val hold=remember<(Int)->Unit>(pad.deviceId){{i->if(i==PadButton.EAST){monitor.finish();app.ui.post{runCatching{start.requestFocus()}}}}}
   // The monitor is this page's while it holds [hold]: a page still sliding out leaves a newer test page's monitor alone.
   DisposableEffect(pad.deviceId){
    monitor.deviceId=pad.deviceId;monitor.onHold=hold
    onDispose{if(monitor.onHold===hold)monitor.reset()}
   }
   // Reset swaps the findings without taking the monitor down.
   SideEffect{if(monitor.onHold===hold)monitor.test=test}
   DisposableEffect(lights){if(canLight)lights?.color(light);onDispose{lights?.close()}}
   LaunchedEffect(Unit){lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED){while(true){shown=monitor.reading;delay(100)}}}
  }
  is PadRef.Remote->LaunchedEffect(pad){
   if(features.light)setLight(light)
   // Polls only while the app is in front: the activity closes the clients when it stops.
   lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED){while(true){
    val reply=withContext(Dispatchers.IO){app.model.feature(pad.hostId,"GET","/mygs/v1/controllers/${pad.padId}/test")}
    val json=reply?.takeIf{it.status==200}?.let{runCatching{JSONObject(String(it.body))}.getOrNull()}
    if(json?.optString("state")=="live"){val r=parseReading(json);test.record(r);shown=r;problem=null;waiting=false}
    else{waiting=true;problem=when(reply?.status){409->"${pad.hostName} is playing a game";null->"${pad.hostName} is offline";200->null;else->"This controller cannot be tested now"}}
    // Each read is its own authenticated connection: about 7 a second keeps the drawing live.
    delay(150)
   }}
  }
 }
 val live:()->PadReading=if(pad is PadRef.Local){{app.padMonitor.reading}} else {{shown}}
 val names=shortNames(family)
 val checklist=testButtons(family,extras=!local)
 // During a test the local controller under test is captured whole; before it, it navigates the page like any other.
 SettingMenuHost(Modifier.fillMaxSize()){
 Column(Modifier.fillMaxSize().padding(top=18.dp,start=if(BuildConfig.LAUNCHER)TAB_START else 0.dp).onPreviewKeyEvent{pad is PadRef.Local&&app.padMonitor.owns(it.nativeKeyEvent.deviceId)}){
  Row(verticalAlignment=Alignment.Bottom){
   Txt(FAMILY_NAMES[family]?:"Controller",Tv.PageTitle)
   Spacer(Modifier.width(14.dp))
   Txt(if(pad is PadRef.Remote)"${pad.name} on ${pad.hostName}" else (pad as PadRef.Local).name,Tv.Caption,Modifier.padding(bottom=5.dp))
   Spacer(Modifier.weight(1f))
   val status=problem?:if(waiting)"Waiting for input" else if(capturing)"Testing" else if(local)"Ready" else "Live"
   Txt(status,Tv.Caption.copy(color=if(problem!=null)Tv.Warn else if(waiting||(local&&!capturing))Tv.Muted else Tv.Ok),Modifier.padding(bottom=5.dp))
  }
  Spacer(Modifier.height(12.dp))
  Row(Modifier.weight(1f),horizontalArrangement=Arrangement.spacedBy(20.dp)){
   Column(Modifier.width(420.dp)){
    PadArt(family,Modifier.fillMaxWidth().aspectRatio(PAD_ART_RATIO).clip(RoundedCornerShape(Tv.CardRadius)).background(Tv.Surface).padding(10.dp),
     reading=live,tested={test.tested},light={if(!canLight)null else if(light<0)Color.Transparent else Color(0xFF000000.toInt() or light)})
    Spacer(Modifier.height(10.dp))
    Checklist(checklist,names,shown,test)
   }
   Column(Modifier.weight(1f).fillMaxSize().verticalScroll(rememberScrollState()),verticalArrangement=Arrangement.spacedBy(8.dp)){
    Card("Sticks",sticksVerdict(test)){
     Row(horizontalArrangement=Arrangement.spacedBy(16.dp)){for(n in 0..1)StickBlock(n,test,live,shown)}
    }
    Card("Triggers",triggersVerdict(test)){
     for(n in 0..1)TriggerRow(names[PadButton.LT+n],n,test,shown)
    }
    if(!local&&(features.touchpad||features.gyro))Card(if(features.touchpad)"Touchpad and motion" else "Motion",if((!features.touchpad||test.touched)&&(!features.gyro||test.moved))"Tested" else "Not tested"){
     Txt(touchLine(shown,features.touchpad),Tv.Row.copy(fontFamily=FontFamily.Monospace))
    }
    if(local)TvButton("Start test",{test=PadTest();app.padMonitor.start()},Modifier.focusRequester(start).remembered("padtest","start",first=true),kind=ButtonKind.PRIMARY)
    SectionTitle("Rumble")
    Row(horizontalArrangement=Arrangement.spacedBy(10.dp)){
     RUMBLE_PATTERNS.forEachIndexed{i,(name,steps)->TvButton(name,{rumble(steps)},if(i==0&&!local)Modifier.remembered("padtest","rumble",first=true) else Modifier)}
     TvButton("Reset",{test=PadTest()})
    }
    if(canLight)ChoiceRow("Light",PAD_LIGHTS,light,{setLight(it)})
    if(!local&&features.players){var players by remember{mutableStateOf(0)};ChoiceRow("Player lights",PLAYERS,players,{players=it;send(JSONObject().put("players",it))})}
    if(!local&&features.adaptive){var effect by remember{mutableStateOf("off")};ChoiceRow("Adaptive triggers",EFFECTS,effect,{effect=it;send(JSONObject().put("trigger",it))})}
   }
  }
 }
 }
}

/** One measuring card: title and what it found so far, then its content. */
@Composable
private fun Card(title:String,verdict:String,content:@Composable ()->Unit){
 Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(Tv.CardRadius)).background(Tv.Surface).padding(12.dp),verticalArrangement=Arrangement.spacedBy(6.dp)){
  Row{
   Txt(title,Tv.ScreenTitle);Spacer(Modifier.weight(1f))
   Txt(verdict,Tv.Caption.copy(color=when(verdict){"Not tested"->Tv.Muted;"Possible drift","Stops short of 100%"->Tv.Warn;else->Tv.Ok}))
  }
  content()
 }
}

/** Buttons pressed at least once: a bar each, green once pressed, accent while held. */
@Composable
private fun Checklist(buttons:List<Int>,names:List<String>,r:PadReading,test:PadTest){
 Row{
  Txt("Buttons pressed",Tv.Caption);Spacer(Modifier.weight(1f))
  Txt("${test.testedCount(buttons)} / ${buttons.size}",Tv.Caption.copy(color=Tv.Foreground,fontWeight=FontWeight.SemiBold))
 }
 Spacer(Modifier.height(4.dp))
 buttons.chunked(12).forEach{row->
  Row(horizontalArrangement=Arrangement.spacedBy(4.dp)){
   row.forEach{i->
    val on=(r.buttons.getOrNull(i)?:0f)>0.5f
    Column(Modifier.width(31.dp),horizontalAlignment=Alignment.CenterHorizontally){
     Spacer(Modifier.fillMaxWidth().height(5.dp).clip(RoundedCornerShape(3.dp)).background(if(on)Tv.Accent else if(test.tested[i])Tv.Ok else Tv.Line))
     Txt(names[i],Tv.Hint.copy(color=if(test.tested[i])Tv.Foreground else Tv.Muted))
    }
   }
  }
 }
}

@Composable
private fun StickBlock(n:Int,test:PadTest,live:()->PadReading,shown:PadReading){
 val s=test.sticks[n]
 Row(horizontalArrangement=Arrangement.spacedBy(10.dp),verticalAlignment=Alignment.CenterVertically){
  StickPlot(n,test,live,Modifier.size(84.dp).clip(RoundedCornerShape(Tv.ControlRadius)).background(Tv.Background))
  Column(verticalArrangement=Arrangement.spacedBy(2.dp)){
   Txt(if(n==0)"Left" else "Right",Tv.Caption)
   // Kept left to right, so in Arabic a minus stays before its number.
   Txt("\u2066%.2f, %.2f\u2069".format(Locale.ROOT,shown.axes[n*2],shown.axes[n*2+1]),Tv.Row.copy(fontWeight=FontWeight.SemiBold))
   Txt("Error "+(circularity(s)?.let{"%.1f%%".format(Locale.ROOT,it*100)}?:"–"),Tv.Caption)
   val drift=s.drift
   Txt("Drift "+(drift?.let{"%.3f".format(Locale.ROOT,it)}?:"–"),Tv.Caption.copy(color=when{drift==null->Tv.Muted;drift>DRIFT_LIMIT->Tv.Warn;else->Tv.Ok}))
  }
 }
}

@Composable
private fun TriggerRow(name:String,n:Int,test:PadTest,shown:PadReading){
 val t=test.triggers[n];val v=shown.buttons[PadButton.LT+n].coerceIn(0f,1f)
 fun pct(x:Float)="${(x*100).toInt()}%"
 Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(10.dp)){
  Txt(name,Tv.Row.copy(fontWeight=FontWeight.SemiBold),Modifier.width(36.dp))
  Canvas(Modifier.weight(1f).height(10.dp).clip(RoundedCornerShape(5.dp)).background(Tv.Background)){
   drawRect(Tv.Accent,size=Size(size.width*v,size.height))
   if(t.peak>0)drawRect(Tv.Warn,Offset(size.width*t.peak-2f,0f),Size(2f,size.height))
  }
  Txt(pct(v),Tv.Row,Modifier.width(44.dp))
  Txt("Peak ${if(t.peak>0)pct(t.peak) else "–"} · Release ${t.release?.let(::pct)?:"–"}",Tv.Caption)
 }
}

private fun touchLine(r:PadReading,touchpad:Boolean):String {
 val parts=mutableListOf<String>()
 if(touchpad)for(i in 0..1)parts+="Finger ${i+1} "+(r.touches.getOrNull(i)?.let{"${(it.x*100).toInt()}, ${(it.y*100).toInt()}"}?:"–")
 r.gyro?.let{g->listOf("Pitch","Roll","Yaw").forEachIndexed{i,n->parts+="$n ${g[i].toInt()}"}}
 return parts.joinToString("  ")
}


