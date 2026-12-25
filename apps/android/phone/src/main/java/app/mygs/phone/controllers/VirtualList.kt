package app.mygs.phone.controllers

import app.mygs.core.virtual.Control
import app.mygs.core.virtual.GyroMode
import app.mygs.core.virtual.Kind
import app.mygs.core.virtual.VirtualController
import kotlin.math.roundToInt

/** A virtual controller tile's tag. */
fun kindTag(k:Kind)=when(k){Kind.XBOX->"Xbox";Kind.PS5->"PS5";Kind.KEYBOARD_MOUSE->"Keyboard"}

/** Holds only the phone's sensors: a motion controller. */
fun motionOnly(vc:VirtualController)=vc.controls.isNotEmpty()&&vc.controls.all{it is Control.Gyro||it is Control.Accelerometer||it is Control.Vibration}

/**
 * A virtual controller tile's line: "Default" for a ready-made one, else the game it is the
 * default for ([games], first by name, with how many more), else what sets it apart, else its control count.
 */
fun virtualLine(vc:VirtualController,ready:Boolean,games:List<String>):String {
 val sorted=games.sortedBy{it.lowercase()}
 return when {
  ready->"Default"
  sorted.isNotEmpty()->sorted.first()+if(sorted.size>1)" +${sorted.size-1}" else ""
  motionOnly(vc)->"Motion only"
  vc.gyro.mode==GyroMode.MOUSE->"Gyro mouse"
  vc.controls.size==1->"1 control"
  else->"${vc.controls.size} controls"
 }
}

const val NAME_MAX=40

/** A name typed for a virtual controller: no control characters, trimmed, at most [NAME_MAX] characters; null when nothing is left. */
fun controllerName(text:String):String? = text.filter{!it.isISOControl()}.trim().take(NAME_MAX).trim().ifEmpty{null}
