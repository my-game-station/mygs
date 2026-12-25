package app.mygs.phone.controllers

import android.hardware.SensorManager
import android.view.MotionEvent
import android.view.Surface
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.pointerInteropFilter
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import app.mygs.core.settings.RowSpec
import app.mygs.core.virtual.Control
import app.mygs.core.virtual.EditHistory
import app.mygs.core.virtual.LAYOUT_FILE_MAX_BYTES
import app.mygs.core.virtual.exportLayout
import app.mygs.core.virtual.importLayout
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import app.mygs.core.virtual.GyroMode
import app.mygs.core.virtual.Kind
import app.mygs.core.virtual.Send
import app.mygs.core.virtual.SizeDp
import app.mygs.core.virtual.VirtualController
import app.mygs.core.virtual.VirtualInput
import app.mygs.core.virtual.VirtualOut
import app.mygs.core.virtual.moved
import app.mygs.phone.DialogButton
import app.mygs.phone.Confirm
import app.mygs.phone.DialogFocus
import app.mygs.phone.EntryFocus
import app.mygs.phone.dialogKeys
import app.mygs.phone.tryFocus
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.phoneFocus
import app.mygs.phone.play.draw
import app.mygs.phone.play.drawnControls
import app.mygs.phone.play.touchLayout
import app.mygs.phone.play.usesMotion
import app.mygs.receiver.PadBit
import app.mygs.receiver.PhoneMotion
import app.mygs.receiver.VirtualPad
import app.mygs.ui.MygsColors
import app.mygs.ui.Cue
import java.util.Locale
import app.mygs.phone.solid
import app.mygs.phone.PhoneLook
import app.mygs.phone.Answer
import app.mygs.ui.PadKeysInDialog

/** What Test's [VirtualInput] sends, kept for the preview and the readout; [changes] counts updates for drawing. */
class TestOut(private val onTick:()->Unit):VirtualOut {
 var pad=VirtualPad();private set
 val keys=BooleanArray(256)
 var clickBits=0;private set
 /** Mouse and scroll moved since Test started. */
 val mouse=IntArray(2);val scroll=IntArray(2)
 var changes by mutableIntStateOf(0);private set
 override fun pad(p:VirtualPad){pad=p;changes++}
 override fun key(evdev:Int,down:Boolean){if(evdev in 1..255)keys[evdev]=down}
 override fun mouse(dx:Int,dy:Int){mouse[0]+=dx;mouse[1]+=dy}
 override fun scroll(dx:Int,dy:Int){scroll[0]+=dx;scroll[1]+=dy}
 override fun clicks(bits:Int){clickBits=bits}
 override fun tick()=onTick()
}

private fun f(v:Float)=String.format(Locale.ROOT,"%.2f",v)

/** One line of what Test sends now: buttons, sticks, triggers, d-pad, touchpad, motion, keys, clicks, mouse and scroll. */
fun readout(kind:Kind,pad:VirtualPad,keys:BooleanArray,clickBits:Int,mouse:IntArray,scroll:IntArray):String{
 val parts=mutableListOf<String>()
 val triggerBits=(1 shl PadBit.L2) or (1 shl PadBit.R2)
 Send.entries.filter{pad.buttons and (1 shl it.bit)!=0&&(1 shl it.bit) and triggerBits==0}.forEach{parts+=it.label(kind)}
 if(pad.leftStick[0]!=0f||pad.leftStick[1]!=0f)parts+="Left ${f(pad.leftStick[0])}, ${f(pad.leftStick[1])}"
 if(pad.rightStick[0]!=0f||pad.rightStick[1]!=0f)parts+="Right ${f(pad.rightStick[0])}, ${f(pad.rightStick[1])}"
 pad.triggers.forEachIndexed{i,v->if(v>0f)parts+="${(if(i==0)Send.L2 else Send.R2).label(kind)} ${(v*100).toInt()}%"}
 val dx=pad.dpad[0];val dy=pad.dpad[1]
 if(dx!=0||dy!=0)parts+="D-pad "+listOfNotNull(if(dy<0)"up" else if(dy>0)"down" else null,if(dx<0)"left" else if(dx>0)"right" else null).joinToString(" ")
 if(pad.touchpad.isNotEmpty())parts+="Touchpad ${pad.touchpad.size}"
 if(pad.gyro!=null)parts+="Motion"
 keys.indices.filter{keys[it]}.forEach{parts+=keyLabel(it)}
 listOf("Left click","Right click","Middle click").forEachIndexed{i,n->if(clickBits and (1 shl i)!=0)parts+=n}
 if(mouse[0]!=0||mouse[1]!=0)parts+="Mouse ${mouse[0]}, ${mouse[1]}"
 if(scroll[0]!=0||scroll[1]!=0)parts+="Scroll ${scroll[0]}, ${scroll[1]}"
 return if(parts.isEmpty())"Nothing pressed" else parts.joinToString("  ")
}

/**
 * The virtual controller editor (Route.Editor): the layout full screen over a dark preview, as it plays. A tap on a
 * control chooses it (dashed outline) and opens its side sheet; a drag moves it, kept on screen; a tap on
 * nothing opens or closes the sheet (Add and Gyro). Test runs the layout through [VirtualInput] with a readout of what it
 * sends. Undo steps back; Save writes it. A controller: the D-pad moves the choice, A or Y opens its sheet, X opens Add,
 * B is Back. Back with unsaved changes asks first. A ready-made controller never arrives here: it opens as a copy.
 */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
fun EditorScreen(app:PhoneApp,id:String){
 val start=remember(id){app.virtuals.all().firstOrNull{it.id==id}}
 if(start==null){
  Box(Modifier.fillMaxSize().background(Color.Black),contentAlignment=Alignment.Center){BasicText("Controller not found",style=Phone.ScreenTitle.copy(color=MygsColors.Muted))}
  return
 }
 val nav=app.nav
 val history=remember(id){EditHistory(start)}
 var saved by remember(id){mutableStateOf(start)}
 var chosenId by remember{mutableStateOf<String?>(null)}
 var sheet by remember{mutableStateOf(false)}
 var testing by remember{mutableStateOf(false)}
 var asking by remember{mutableStateOf(false)}
 var failed by remember{mutableStateOf(false)}
 var moving by remember{mutableStateOf<Control?>(null)}
 val leave=remember{booleanArrayOf(false)}
 val vc=history.current
 val edit:Edit={group,change->failed=false;history.apply(group,change)}

 fun save():Boolean{
  val ok=app.virtuals.save(history.current)
  if(ok){saved=history.current;failed=false;app.cue(Cue.CONFIRM)} else {failed=true;app.cue(Cue.ERROR)}
  return ok
 }
 fun goBack(){app.cue(Cue.BACK);app.back()}
 // Import and Export: a layout file through the system's file picker. Import replaces this layout as one Undo step, keeping its id.
 // shortcut: the file is read and written on the main thread, fine at the 256 KiB cap; move it off if a slow provider stalls the editor.
 val ctx=LocalContext.current
 var notLayout by remember{mutableStateOf(false)}
 val exporter=rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/json")){uri->
  if(uri==null)return@rememberLauncherForActivityResult
  val ok=runCatching{ctx.contentResolver.openOutputStream(uri,"wt")!!.use{it.write(exportLayout(history.current).toByteArray())}}.isSuccess
  app.cue(if(ok)Cue.CONFIRM else Cue.ERROR)
 }
 val importer=rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()){uri->
  if(uri==null)return@rememberLauncherForActivityResult
  val bytes=runCatching{ctx.contentResolver.openInputStream(uri)!!.use{s->java.io.ByteArrayOutputStream().also{o->val b=ByteArray(8192);while(o.size()<=LAYOUT_FILE_MAX_BYTES){val n=s.read(b);if(n<0)break;o.write(b,0,n)}}.toByteArray()}}.getOrNull()
  val read=bytes?.let(::importLayout)
  notLayout=read==null
  if(read==null)app.cue(Cue.ERROR) else {chosenId=null;sheet=false;edit(null){read.copy(id=it.id)};app.cue(Cue.CONFIRM)}
 }
 // Back closes what is open first: a list (through PhoneNav.menuClose), the question, Test, the sheet; then asks when changes are unsaved.
 DisposableEffect(Unit){
  nav.editorBack={
   when{
    leave[0]->false
    asking->{asking=false;true}
    testing->{testing=false;true}
    sheet->{sheet=false;true}
    history.current!=saved->{asking=true;true}
    else->false
   }
  }
  onDispose{nav.editorBack=null}
 }

 val keyboard=LocalInputModeManager.current.inputMode==InputMode.Keyboard
 val preview=remember{FocusRequester()}
 val first=remember{FocusRequester()}
 val adding=remember{FocusRequester()}
 var focusTo by remember{mutableStateOf<FocusRequester?>(null)}
 LaunchedEffect(focusTo){focusTo?.let{withFrameNanos{};runCatching{it.requestFocus()};focusTo=null}}
 // Keyboard mode: focus starts on the first control; it is the editor's entry for the root rule too.
 LaunchedEffect(Unit){if(keyboard)chosenId=vc.controls.firstOrNull()?.id}
 EntryFocus{if(chosenId==null)chosenId=history.current.controls.firstOrNull()?.id;preview.tryFocus()}
 LaunchedEffect(sheet){if(!sheet&&keyboard)runCatching{preview.requestFocus()}}

 BoxWithConstraints(Modifier.fillMaxSize().background(Color.Black).windowInsetsPadding(WindowInsets.displayCutout).onPreviewKeyEvent{
  when(it.key){
   // A direction that moves focus off the preview (to the toolbar, in a sheet) plays its cue.
   Key.DirectionUp,Key.DirectionDown,Key.DirectionLeft,Key.DirectionRight->{if(it.type==KeyEventType.KeyDown)app.lastMoveAt=android.os.SystemClock.uptimeMillis();false}
   // B is Back; consumed whole so Android does not also send it as the system Back key.
   Key.ButtonB->{if(it.type==KeyEventType.KeyUp)goBack();true}
   else->false
  }
 }){
  val w=maxWidth.value;val h=maxHeight.value
  val density=LocalDensity.current.density
  val measurer=rememberTextMeasurer()
  val chosen=vc.controls.firstOrNull{it.id==chosenId}
  val current by rememberUpdatedState(vc)

  val view=LocalView.current
  val out=remember(testing){TestOut(app.player::tick)}
  val layout=remember(vc,testing){if(testing)touchLayout(vc) else null}
  val input=remember(layout,w,h){layout?.let{VirtualInput(it,SizeDp(w,h),out)}}
  // Test uses the phone's motion like play does, for a layout that uses it.
  DisposableEffect(input){
   val m=if(input!=null&&usesMotion(vc))PhoneMotion(ctx.getSystemService(SensorManager::class.java),{view.display?.rotation?:Surface.ROTATION_90}){g,a,t->
    synchronized(out){input.motion(g,a,t)}
   }.takeIf{it.start()} else null
   onDispose{m?.stop()}
  }
  // Each frame, as play does on each input tick: a motion sample that went stale stops counting.
  LaunchedEffect(input){if(input!=null&&(usesMotion(vc)||vc.hasAutoFire()))while(true)withFrameNanos{synchronized(out){input.refresh()}}}

  val shown=layout?:moving?.let{m->vc.copy(controls=vc.controls.map{if(it.id==m.id)m else it})}?:vc
  val drawn=remember(shown,w,h,density){drawnControls(shown,w,h,density,measurer)}
  val stroke=remember(density){Stroke(2*density)}
  val dashed=remember(density){Stroke(2*density,pathEffect=PathEffect.dashPathEffect(floatArrayOf(6*density,4*density)))}
  val neutral=remember{VirtualPad()};val none=remember{BooleanArray(256)};val at=remember{FloatArray(2)}

  val touch=if(input!=null)Modifier.pointerInteropFilter{e->
   synchronized(out){
    when(e.actionMasked){
     MotionEvent.ACTION_DOWN,MotionEvent.ACTION_POINTER_DOWN->{val i=e.actionIndex;val x=e.getX(i)/density;val y=e.getY(i)/density;input.down(e.getPointerId(i),x,y)}
     MotionEvent.ACTION_MOVE->for(i in 0 until e.pointerCount)input.move(e.getPointerId(i),e.getX(i)/density,e.getY(i)/density)
     MotionEvent.ACTION_UP,MotionEvent.ACTION_POINTER_UP->input.up(e.getPointerId(e.actionIndex))
     MotionEvent.ACTION_CANCEL->input.releaseAll()
    }
   }
   true
  } else Modifier.pointerInput(w,h){
   awaitEachGesture{
    val down=awaitFirstDown()
    val hit=controlAt(current,down.position.x/density,down.position.y/density,w,h)
    var dragged=false
    while(true){
     val ch=awaitPointerEvent().changes.firstOrNull{it.id==down.id}?:break
     if(!ch.pressed)break
     val d=ch.position-down.position
     if(!dragged&&d.getDistance()>viewConfiguration.touchSlop)dragged=true
     if(dragged&&hit!=null){chosenId=hit.id;moving=hit.moved(hit.x+d.x/density/w,hit.y+d.y/density/h);ch.consume()}
    }
    val m=moving
    if(m!=null){moving=null;edit(null){it.change(m.id){kept(m,w,h)}}}
    else if(!dragged){if(hit!=null){chosenId=hit.id;sheet=true} else {chosenId=null;sheet=!sheet}}
   }
  }

  Canvas(Modifier.fillMaxSize().focusRequester(preview).onKeyEvent{e->
   if(e.type!=KeyEventType.KeyDown||testing)return@onKeyEvent false
   fun to(dx:Int,dy:Int)=nextControl(vc.controls,chosen,dx,dy,w,h)?.let{chosenId=it.id;app.cue(Cue.NAVIGATE);true}?:false
   when(e.key){
    Key.DirectionLeft->to(-1,0);Key.DirectionRight->to(1,0);Key.DirectionUp->to(0,-1);Key.DirectionDown->to(0,1)
    Key.ButtonA,Key.ButtonY->{sheet=true;focusTo=if(chosen!=null)first else adding;true}
    Key.ButtonX->{sheet=true;focusTo=adding;true}
    else->false
   }
  }.focusable().then(touch)){
   out.changes
   synchronized(out){
    for(d in drawn)if(input!=null)draw(d,out.pad,out.keys,out.clickBits,input,at,stroke) else draw(d,neutral,none,0,null,at,stroke)
   }
   if(input==null)drawn.firstOrNull{it.c.id==chosenId}?.let{d->
    val p=4*density
    drawRoundRect(MygsColors.Accent,Offset(d.l-p,d.t-p),Size(d.r-d.l+2*p,d.b-d.t+2*p),CornerRadius(10*density),style=dashed)
   }
  }

  Toolbar(app,vc,testing,history.canUndo,failed,Modifier.align(Alignment.TopCenter).padding(top=6.dp),
   test={testing=!testing;sheet=false},undo={if(history.canUndo){failed=false;history.undo();app.cue(Cue.BACK)} else app.cue(Cue.ERROR)},save={save()},
   onImport={notLayout=false;importer.launch(arrayOf("application/json","text/plain","application/octet-stream"))},
   onExport={exporter.launch("${history.current.name.replace(Regex("[^A-Za-z0-9 _-]"),"").trim().ifEmpty{"Layout"}}.json")},notLayout=notLayout)

  if(testing)BasicText(run{out.changes;synchronized(out){readout(vc.kind,out.pad,out.keys,out.clickBits,out.mouse,out.scroll)}},
   Modifier.align(Alignment.BottomCenter).padding(bottom=8.dp).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Surface.copy(alpha=0.9f))
    .padding(horizontal=10.dp,vertical=6.dp),style=Phone.Caption.copy(color=MygsColors.Foreground),maxLines=1)

  if(sheet&&!testing){
   // The sheet sits right, or left while the chosen control is under it.
   val left=chosen!=null&&chosen.x*w>w-280f
   ControlSheet(vc,chosen,w,h,edit,{val gone=chosen?.id;chosenId=null;if(gone!=null)edit(null){removeControl(it,gone)}},
    {p->val (next,newId)=addControl(history.current,p,w,h);edit(null){next};chosenId=newId},first,adding,
    Modifier.align(if(left)Alignment.CenterStart else Alignment.CenterEnd).padding(top=48.dp,bottom=6.dp,start=6.dp,end=6.dp).width(260.dp).fillMaxHeight()
     // A slider let go (finger lifted, or Left or Right released): the next drag is its own Undo step.
     .pointerInput(Unit){awaitEachGesture{awaitFirstDown(false,PointerEventPass.Initial);waitForUpOrCancellation(PointerEventPass.Initial);history.endGroup()}}
     .onPreviewKeyEvent{if(it.type==KeyEventType.KeyUp)history.endGroup();false})
  }
 }
 if(asking)UnsavedDialog(keep={asking=false},discard={asking=false;leave[0]=true;app.back()},save={asking=false;if(save()){leave[0]=true;app.back()}})
}

/** Name, kind, Test, Undo, Save, Import, Export; "Could not save" when the last save failed, "Not a layout file" when an import was refused. */
@Composable
private fun Toolbar(app:PhoneApp,vc:VirtualController,testing:Boolean,canUndo:Boolean,failed:Boolean,modifier:Modifier,test:()->Unit,undo:()->Unit,save:()->Unit,
 onImport:()->Unit,onExport:()->Unit,notLayout:Boolean){
 Row(modifier.clip(RoundedCornerShape(Phone.CardRadius)).background(MygsColors.Surface.copy(alpha=0.9f)).padding(horizontal=8.dp,vertical=4.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
  BasicText(vc.name,Modifier.padding(start=4.dp),style=Phone.Row,maxLines=1)
  BasicText(kindTag(vc.kind),Modifier.clip(RoundedCornerShape(4.dp)).background(MygsColors.Raised).padding(horizontal=4.dp),style=Phone.Hint)
  Pill(if(testing)"Done" else "Test",testing,true,test)
  Pill("Undo",false,canUndo,undo)
  Pill("Save",true,true,save)
  if(!testing){Pill("Import",false,true,onImport);Pill("Export",false,true,onExport)}
  if(failed)BasicText("Could not save",style=Phone.Caption.copy(color=MygsColors.Warn))
  else if(notLayout)BasicText("Not a layout file",style=Phone.Caption.copy(color=MygsColors.Warn))
 }
}

@Composable
private fun Pill(label:String,accent:Boolean,enabled:Boolean,onClick:()->Unit){
 Box(Modifier.phoneFocus(onClick,look=if(accent)PhoneLook.GLOW else PhoneLook.FLAT).clip(RoundedCornerShape(Phone.ControlRadius)).background(if(accent)MygsColors.Accent else MygsColors.Raised).padding(horizontal=12.dp,vertical=6.dp)){
  BasicText(label,style=Phone.Caption.copy(color=if(accent)MygsColors.OnAccent else if(enabled)MygsColors.Foreground else MygsColors.Muted))
 }
}

/** Back with unsaved changes: Keep editing, Discard or Save. Focus on Save, so A saves and leaves and B keeps editing ([Confirm.SAVE_CHANGES]). */
@Composable
private fun UnsavedDialog(keep:()->Unit,discard:()->Unit,save:()->Unit){
 Dialog(onDismissRequest=keep){
  PadKeysInDialog()
  val saving=remember{FocusRequester()};val keeping=remember{FocusRequester()}
  DialogFocus(if(Confirm.SAVE_CHANGES.onAction)saving else keeping)
  Column(Modifier.solid(MygsColors.Line).padding(16.dp).dialogKeys(keep),
   verticalArrangement=Arrangement.spacedBy(12.dp)){
   BasicText("Save changes?",style=Phone.ScreenTitle)
   Row(horizontalArrangement=Arrangement.spacedBy(8.dp)){
    DialogButton("Keep editing",Answer.PLAIN,Modifier.focusRequester(keeping),onClick=keep)
    DialogButton("Discard",Answer.DANGER,Modifier,onClick=discard)
    DialogButton("Save",Answer.MAIN,Modifier.focusRequester(saving),onClick=save)
   }
  }
 }
}
