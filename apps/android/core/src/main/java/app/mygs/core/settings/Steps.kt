package app.mygs.core.settings

import kotlin.math.abs

/** Left and Right move through a list and stop at its ends: the new index, or null when nothing changes. */
fun stepIndex(count:Int,index:Int,delta:Int):Int? =(index+delta).takeIf{it in 0 until count&&it!=index}

enum class RowKey { LEFT, RIGHT }
/** A switch: Left is off, Right is on (A toggles it). Null when nothing changes. */
fun switchKey(value:Boolean,key:RowKey):Boolean? =when(key){RowKey.LEFT->false;RowKey.RIGHT->true}.takeIf{it!=value}

/** The values a slider takes: its marked points ([ticks]) when it has them, else every [step] from [min] to [max]. */
data class SliderRange(val min:Int=0,val max:Int=100,val step:Int=1,val ticks:List<Int>?=null){
 /** One move along the track; a value between two marked points goes to the next one that way. Null at an end. */
 fun step(value:Int,forward:Boolean):Int? {
  val next=if(!ticks.isNullOrEmpty()){if(forward)ticks.firstOrNull{it>value} else ticks.lastOrNull{it<value}}
   else (value.toLong()+if(forward)step.toLong() else -step.toLong()).coerceIn(min.toLong(),max.toLong()).toInt()
  return next?.takeIf{it!=value}
 }
 /** The value at [fraction] (0 to 1) of the track, as a finger drags it: the nearest marked point, else the nearest [step]. */
 fun at(fraction:Float):Int {
  val f=fraction.coerceIn(0f,1f)
  if(!ticks.isNullOrEmpty())return ticks[Math.round(f*(ticks.size-1))]
  return (min+Math.round(f*(max-min)/step.toFloat())*step).coerceIn(min,max)
 }
 /** Where [value] sits on the track, 0 to 1. Marked points are spread evenly, as on the desktop. */
 fun fraction(value:Int):Float {
  if(!ticks.isNullOrEmpty())return if(ticks.size<2)0f else (ticks.indices.minByOrNull{abs(ticks[it].toLong()-value)}?:0).toFloat()/(ticks.size-1)
  return if(max<=min)0f else ((value.toLong()-min).toFloat()/(max.toLong()-min)).coerceIn(0f,1f)
 }
}

/** Where a list opens: under its row, above it when there is no room below, else against the bottom edge. */
fun menuTop(rowTop:Int,rowBottom:Int,height:Int,hostHeight:Int,gap:Int):Int =when {
 rowBottom+gap+height<=hostHeight->rowBottom+gap
 rowTop-gap-height>=0->rowTop-gap-height
 else->(hostHeight-height).coerceAtLeast(0)
}

/** B with a list open closes it. Once the screen was left it is passed on: the screen stays composed while it slides away, and this hook with it. */
fun menuBack(onScreen:Boolean,close:()->Unit):Boolean {if(onScreen)close();return onScreen}
