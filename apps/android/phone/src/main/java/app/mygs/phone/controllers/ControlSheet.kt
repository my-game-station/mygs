package app.mygs.phone.controllers

import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import app.mygs.ui.BasicText
import app.mygs.phone.EntryFocus
import app.mygs.phone.sheetScroll
import app.mygs.phone.tryFocus
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.unit.dp
import app.mygs.core.settings.Choice
import app.mygs.core.settings.RowSpec
import app.mygs.core.settings.SettingInfo
import app.mygs.core.virtual.Activation
import app.mygs.core.virtual.Control
import app.mygs.core.virtual.GyroMode
import app.mygs.core.virtual.Send
import app.mygs.core.virtual.Side
import app.mygs.core.virtual.VirtualController
import app.mygs.core.virtual.with
import app.mygs.phone.Phone
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.CompositionLocalProvider
import app.mygs.ui.LinkRow
import app.mygs.ui.LocalRowFill
import app.mygs.ui.SettingMenuHost
import app.mygs.ui.SettingSection
import app.mygs.ui.SpecControl
import app.mygs.phone.phoneFocus
import app.mygs.phone.play.GYRO_SENSITIVITY
import app.mygs.phone.play.gyroChoices
import app.mygs.ui.MygsColors
import kotlin.math.roundToInt
import app.mygs.core.virtual.GyroSetting

/** One editor change: [group] merges a slider's drag into one Undo step. */
typealias Edit=(group:Any?,change:(VirtualController)->VirtualController)->Unit

private fun info(title:String)=SettingInfo(title,"")
private val SIDES=listOf(Choice(Side.LEFT,"Left"),Choice(Side.RIGHT,"Right"))
private val CLICKS=listOf(Choice(0,"Left"),Choice(1,"Right"),Choice(2,"Middle"))
private val ACTIVATIONS=listOf(Choice(Activation.ALWAYS,"Always"),Choice(Activation.TOUCHING,"While touching"),Choice(Activation.HOLDING,"While holding a control"))
private fun Control.isSensor()=this is Control.Gyro||this is Control.Accelerometer||this is Control.Vibration

/** The chosen control's rows: size (a mouse area's width and height), opacity, what it sends, its vibration tick. */
fun controlRows(vc:VirtualController,c:Control,w:Float,h:Float,edit:Edit):List<RowSpec>{
 val id=c.id
 fun set(group:Any?=null,f:(Control)->Control)=edit(group){it.change(id,f)}
 // A new size is stored where it shows: on screen.
 fun size(group:Any?,f:(Control)->Control)=set(group){kept(f(it),w,h)}
 val rows=mutableListOf<RowSpec>()
 if(c is Control.MouseArea){
  rows+=RowSpec.Slider("width",info("Width"),(c.width*100).roundToInt(),AREA,{v->size("width:$id"){(it as Control.MouseArea).area(v/100f,it.height)}}){"$it%"}
  rows+=RowSpec.Slider("height",info("Height"),(c.height*100).roundToInt(),AREA,{v->size("height:$id"){(it as Control.MouseArea).area(it.width,v/100f)}}){"$it%"}
 } else if(!c.isSensor()) rows+=RowSpec.Slider("size",info("Size"),c.size.roundToInt(),SIZE,{v->size("size:$id"){resized(it,v.toFloat())}}){"$it dp"}
 if(!c.isSensor())rows+=RowSpec.Slider("opacity",info("Opacity"),(c.opacity*100).roundToInt(),OPACITY,{v->set("opacity:$id"){it.with(opacity=v/100f)}}){"$it%"}
 when(c){
  is Control.Button->{
   rows+=RowSpec.Pick("sends",info("Sends"),Send.entries.map{Choice(it,it.label(vc.kind))},c.send){s->set{(it as Control.Button).copy(send=s)}}
   rows+=RowSpec.Toggle("auto_fire",info("Auto-fire"),c.autoFire){a->set{(it as Control.Button).copy(autoFire=a)}}
  }
  is Control.Stick->rows+=RowSpec.Pick("sends",info("Sends"),SIDES,c.side){s->set{(it as Control.Stick).copy(side=s)}}
  is Control.Trigger->rows+=RowSpec.Pick("sends",info("Sends"),SIDES,c.side){s->set{(it as Control.Trigger).copy(side=s)}}
  is Control.Key->rows+=RowSpec.Pick("sends",info("Sends"),KEYS,c.evdev){k->set{(it as Control.Key).copy(evdev=k,label=keyLabel(k))}}
  is Control.Click->rows+=RowSpec.Pick("sends",info("Sends"),CLICKS,c.button){b->set{(it as Control.Click).copy(button=b)}}
  is Control.StickKeys->{
   val now=listOf(c.up,c.left,c.down,c.right)
   val preset=when(now){WASD->"wasd";ARROWS->"arrows";else->null}
   rows+=RowSpec.Pick("sends",info("Sends"),listOf(Choice("wasd","WASD"),Choice("arrows","Arrows"),Choice(null,"Four keys")),preset){p->
    val k=when(p){"wasd"->WASD;"arrows"->ARROWS;else->null}
    if(k!=null)set{(it as Control.StickKeys).copy(up=k[0],left=k[1],down=k[2],right=k[3])}
   }
   listOf("Up" to c.up,"Left" to c.left,"Down" to c.down,"Right" to c.right).forEachIndexed{i,(name,code)->
    rows+=RowSpec.Pick("key$i",info(name),KEYS,code){k->set{s->(s as Control.StickKeys).let{when(i){0->it.copy(up=k);1->it.copy(left=k);2->it.copy(down=k);else->it.copy(right=k)}}}}
   }
  }
  else->{}
 }
 if(!c.isSensor())rows+=RowSpec.Toggle("tick",info("Vibration tick"),c.tick){t->set{it.with(tick=t)}}
 return rows
}

/** The layout's gyro: what it does, how strongly, and when it is active (a chosen control held). */
fun gyroRows(vc:VirtualController,edit:Edit):List<RowSpec>{
 val g=vc.gyro
 fun set(group:Any?=null,f:(GyroSetting)->GyroSetting)=edit(group){it.copy(gyro=f(it.gyro))}
 val rows=mutableListOf<RowSpec>(RowSpec.Pick("gyro",info("Gyro"),gyroChoices(vc.kind),g.mode){m->set{it.copy(mode=m)}})
 if(g.mode==GyroMode.OFF)return rows
 rows+=RowSpec.Slider("gyro_sensitivity",info("Sensitivity"),(g.sensitivity*100).roundToInt(),GYRO_SENSITIVITY,{v->set("gyro_sensitivity"){it.copy(sensitivity=v/100f)}}){"$it%"}
 val holdable=vc.controls.filterNot{it.isSensor()}
 rows+=RowSpec.Pick("gyro_active",info("Active"),ACTIVATIONS,g.active){a->
  set{it.copy(active=a,holdControl=if(a==Activation.HOLDING)it.holdControl?.takeIf{h->holdable.any{c->c.id==h}}?:holdable.firstOrNull()?.id else it.holdControl)}
 }
 if(g.active==Activation.HOLDING)rows+=RowSpec.Pick("gyro_hold",info("Held control"),holdable.map{Choice<String?>(it.id,controlName(it,vc.kind))},g.holdControl){h->set{it.copy(holdControl=h)}}
 return rows
}

/**
 * The editor's side sheet: the [chosen] control's rows and Remove, then Add (the palette), then Gyro. [first] takes a
 * controller's focus when the sheet opens on a control, [adding] when it opens on Add.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ControlSheet(vc:VirtualController,chosen:Control?,w:Float,h:Float,edit:Edit,remove:()->Unit,add:(Palette)->Unit,
 first:FocusRequester,adding:FocusRequester,modifier:Modifier)=SettingMenuHost(modifier.clip(RoundedCornerShape(Phone.CardRadius)).background(MygsColors.Surface.copy(alpha=0.94f))){
 // The shared controls on raised rows; a choice's list opens over the sheet, and Back closes it first.
 CompositionLocalProvider(LocalRowFill provides MygsColors.Raised){
 EntryFocus(sheet=true){(if(chosen!=null)first else adding).tryFocus()}
 Column(Modifier.fillMaxSize().focusGroup().sheetScroll(rememberScrollState()).padding(12.dp),verticalArrangement=Arrangement.spacedBy(4.dp)){
  if(chosen!=null){
   BasicText(controlName(chosen,vc.kind),Modifier.padding(start=8.dp,bottom=2.dp),style=Phone.ScreenTitle)
   controlRows(vc,chosen,w,h,edit).forEachIndexed{i,spec->
    SpecControl(spec,if(i==0)Modifier.focusRequester(first) else Modifier)
   }
   LinkRow("Remove","",if(chosen.isSensor())Modifier.focusRequester(first) else Modifier,ink=MygsColors.Danger,onClick=remove)
  }
  SettingSection("Add",modifier=Modifier.padding(top=6.dp))
  FlowRow(Modifier.padding(4.dp),horizontalArrangement=Arrangement.spacedBy(6.dp),verticalArrangement=Arrangement.spacedBy(6.dp)){
   Palette.entries.forEachIndexed{i,p->
    Box(Modifier.then(if(i==0)Modifier.focusRequester(adding) else Modifier).phoneFocus({add(p)}).clip(RoundedCornerShape(Phone.ControlRadius))
     .background(MygsColors.Raised).padding(horizontal=10.dp,vertical=6.dp)){
     BasicText("+ ${p.label}",style=Phone.Caption.copy(color=MygsColors.Foreground))
    }
   }
  }
  SettingSection("Gyro",modifier=Modifier.padding(top=6.dp))
  gyroRows(vc,edit).forEach{spec->SpecControl(spec)}
 }
 }
}
