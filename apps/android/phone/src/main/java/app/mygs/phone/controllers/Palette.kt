package app.mygs.phone.controllers

import app.mygs.core.settings.Choice
import app.mygs.core.virtual.Activation
import app.mygs.core.settings.SliderRange
import app.mygs.core.virtual.Control
import app.mygs.core.virtual.Kind
import app.mygs.core.virtual.Send
import app.mygs.core.virtual.Side
import app.mygs.core.virtual.VirtualController
import app.mygs.core.virtual.place
import app.mygs.core.virtual.with
import kotlin.math.abs

/** What the editor's Add part offers, in the spec's order. */
enum class Palette(val label:String){
 BUTTON("Button"),STICK("Stick"),DPAD("D-pad"),TRIGGER("Trigger"),TOUCHPAD("Touchpad"),KEY("Key"),STICK_KEYS("Stick to keys"),
 MOUSE_AREA("Mouse area"),CLICK("Click"),SCROLL("Scroll"),GYRO("Gyro"),ACCELEROMETER("Accelerometer"),VIBRATION("Vibration")
}

/** A control's size in dp: 40 dp is about a fingertip; above 160 dp [place] caps it at 40% of the short side anyway. */
val SIZE=SliderRange(40,160,4)
/** A mouse area's width and height, in percent of the screen. */
val AREA=SliderRange(10,100,5)
/** Opacity in percent: at 10% a control is faint but still found. */
val OPACITY=SliderRange(10,100,5)

/** Common keys for a key or stick to keys, by evdev code, with their labels. */
val KEYS:List<Choice<Int>> = listOf(1 to "Esc",15 to "Tab",28 to "Enter",57 to "Space",14 to "Backspace",42 to "Shift",29 to "Ctrl",56 to "Alt",
 103 to "Up",108 to "Down",105 to "Left",106 to "Right") .map{Choice(it.first,it.second)} +
 "QWERTYUIOP".mapIndexed{i,c->Choice(16+i,"$c")} + "ASDFGHJKL".mapIndexed{i,c->Choice(30+i,"$c")} + "ZXCVBNM".mapIndexed{i,c->Choice(44+i,"$c")} +
 (1..9).map{Choice(1+it,"$it")} + Choice(11,"0") + (1..10).map{Choice(58+it,"F$it")}

fun keyLabel(code:Int)=KEYS.firstOrNull{it.value==code}?.label?:"Key $code"

/** WASD and the arrows as up, left, down, right. */
val WASD=listOf(17,30,31,32)
val ARROWS=listOf(103,105,108,106)

/** The control's name in the editor. */
fun controlName(c:Control,kind:Kind):String=when(c){
 is Control.Button->"Button ${c.send.label(kind)}"
 is Control.Stick->if(c.side==Side.LEFT)"Left stick" else "Right stick"
 is Control.DPad->"D-pad"
 is Control.Trigger->if(c.side==Side.LEFT)"Left trigger" else "Right trigger"
 is Control.Touchpad->"Touchpad"
 is Control.Key->"Key ${c.label}"
 is Control.StickKeys->"Stick to keys"
 is Control.MouseArea->"Mouse area"
 is Control.Click->when(c.button){0->"Left click";1->"Right click";else->"Middle click"}
 is Control.Scroll->"Scroll"
 is Control.Gyro->"Gyro"
 is Control.Accelerometer->"Accelerometer"
 is Control.Vibration->"Vibration"
}

/** [c] fully on a [w] x [h] dp screen, stored with its centre where [place] shows it. */
fun kept(c:Control,w:Float,h:Float):Control{
 val r=place(c,w,h)
 return c.with(x=(r.left+r.right)/2/w,y=(r.top+r.bottom)/2/h)
}

/** [c] at [size] dp, held to [SIZE]. */
fun resized(c:Control,size:Float)=c.with(size=size.coerceIn(SIZE.min.toFloat(),SIZE.max.toFloat()))

/** A mouse area at [width] and [height] fractions, each held to [AREA]. */
fun Control.MouseArea.area(width:Float,height:Float)=copy(width=width.coerceIn(AREA.min/100f,AREA.max/100f),height=height.coerceIn(AREA.min/100f,AREA.max/100f))

/** [vc] with the control [id] changed by [f]. */
fun VirtualController.change(id:String,f:(Control)->Control)=copy(controls=controls.map{if(it.id==id)f(it) else it})

/**
 * [vc] with a new [item] at the screen's centre (kept on screen), and the new control's id. Defaults:
 * a button sends the first face or shoulder button the layout lacks, a stick or trigger takes the free side, a key is
 * Space, a click the first free mouse button.
 */
fun addControl(vc:VirtualController,item:Palette,w:Float,h:Float):Pair<VirtualController,String>{
 val cs=vc.controls
 val id=generateSequence(1){it+1}.map{"${item.name.lowercase()}-$it"}.first{n->cs.none{it.id==n}}
 fun side(taken:(Side)->Boolean)=if(taken(Side.LEFT)&&!taken(Side.RIGHT))Side.RIGHT else Side.LEFT
 val x=0.5f;val y=0.5f
 val c:Control=when(item){
  Palette.BUTTON->Control.Button(id,x,y,56f,send=Send.entries.firstOrNull{s->cs.none{it is Control.Button&&it.send==s}}?:Send.SOUTH)
  Palette.STICK->Control.Stick(id,x,y,112f,side=side{s->cs.any{it is Control.Stick&&it.side==s}})
  Palette.DPAD->Control.DPad(id,x,y,112f)
  Palette.TRIGGER->Control.Trigger(id,x,y,64f,side=side{s->cs.any{it is Control.Trigger&&it.side==s}})
  Palette.TOUCHPAD->Control.Touchpad(id,x,y,120f)
  Palette.KEY->Control.Key(id,x,y,56f,evdev=57,label="Space")
  Palette.STICK_KEYS->Control.StickKeys(id,x,y,140f)
  Palette.MOUSE_AREA->Control.MouseArea(id,x,y,width=0.4f,height=0.6f)
  Palette.CLICK->Control.Click(id,x,y,64f,button=(0..2).firstOrNull{b->cs.none{it is Control.Click&&it.button==b}}?:0)
  Palette.SCROLL->Control.Scroll(id,x,y,64f)
  Palette.GYRO->Control.Gyro(id,x,y)
  Palette.ACCELEROMETER->Control.Accelerometer(id,x,y)
  Palette.VIBRATION->Control.Vibration(id,x,y)
 }
 return vc.copy(controls=cs+kept(c,w,h)) to id
}

/**
 * The control a D-pad press moves the selection to from [from], [dx], [dy] one of -1, 0, 1: the nearest one that way,
 * a sideways step counting double. Null when none lies that way.
 */
fun nextControl(controls:List<Control>,from:Control?,dx:Int,dy:Int,w:Float,h:Float):Control?{
 if(from==null)return controls.firstOrNull()
 val fx=from.x*w;val fy=from.y*h
 return controls.filter{it.id!=from.id}.mapNotNull{c->
  val ax=c.x*w-fx;val ay=c.y*h-fy
  val along=ax*dx+ay*dy;val across=abs(ax*dy)+abs(ay*dx)
  if(along<=0f)null else c to along+2*across
 }.minByOrNull{it.second}?.first
}

/** The control under [x], [y] dp: the topmost one above any mouse area, then a mouse area. */
fun controlAt(vc:VirtualController,x:Float,y:Float,w:Float,h:Float):Control?{
 fun inside(c:Control)=place(c,w,h).let{x>=it.left&&x<=it.right&&y>=it.top&&y<=it.bottom}
 return vc.controls.lastOrNull{it !is Control.MouseArea&&inside(it)}?:vc.controls.lastOrNull{it is Control.MouseArea&&inside(it)}
}

/** [vc] without the control [id]; a gyro held by it moves to the first other touch control, or with none left is always active. */
fun removeControl(vc:VirtualController,id:String):VirtualController{
 val rest=vc.controls.filterNot{it.id==id}
 val g=vc.gyro
 val gyro=if(g.holdControl!=id)g else rest.firstOrNull{it !is Control.Gyro&&it !is Control.Accelerometer&&it !is Control.Vibration}
  ?.let{g.copy(holdControl=it.id)}?:g.copy(active=Activation.ALWAYS,holdControl=null)
 return vc.copy(controls=rest,gyro=gyro)
}
