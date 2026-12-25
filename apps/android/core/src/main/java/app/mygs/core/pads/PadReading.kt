package app.mygs.core.pads

import app.mygs.receiver.PadBit
import org.json.JSONArray
import org.json.JSONObject

/**
 * One reading in the W3C standard gamepad layout: 17 buttons (0 to 1), then the extras some
 * controllers have (touchpad, mute, Edge Fn and back), four stick axes, and from a host every
 * stick position since the previous reading, the touch points (0 to 1) and the gyro (degrees
 * per second).
 */
class PadReading(
 val buttons:FloatArray=FloatArray(STANDARD_BUTTONS),val axes:FloatArray=FloatArray(4),
 val trail:List<FloatArray> = emptyList(),val touches:List<Touch?> = emptyList(),val gyro:FloatArray?=null,
)

/** A touch point on a controller's touchpad, 0 to 1 across. */
data class Touch(val x:Float,val y:Float)

/** A controller the host reports (`GET /mygs/v1/controllers`); [family] picks its drawing. */
data class HostPad(val id:String,val name:String,val line:String,val family:String="generic",val battery:Int?=null,val charging:Boolean=false)

fun parseHostPads(body:String):List<HostPad> {
 val list=JSONObject(body).optJSONArray("pads")?:return emptyList()
 return (0 until minOf(list.length(),16)).mapNotNull{i->
  val p=list.optJSONObject(i)?:return@mapNotNull null
  val parts=mutableListOf(if(p.optString("connection")=="usb")"USB" else "Bluetooth")
  if(p.optBoolean("charging"))parts+="Charging" else if(!p.isNull("battery")&&p.has("battery"))parts+="${p.optInt("battery")}%"
  p.optString("playing").takeIf{it.isNotBlank()&&it!="null"}?.let{parts+="Playing $it"}
  val family=p.optString("family").takeIf{it in FAMILY_NAMES}?:"generic"
  HostPad(p.optString("id").takeIf{it.isNotEmpty()}?:return@mapNotNull null,p.optString("name","Controller"),parts.joinToString(" · "),family,
   if(!p.isNull("battery")&&p.has("battery"))p.optInt("battery").coerceIn(0,100) else null,p.optBoolean("charging"))
 }
}

/** Canonical bit to the test page's button: the W3C order, then touchpad and mute. */
val PAD_PLACE=mapOf(PadBit.SOUTH to 0,PadBit.EAST to 1,PadBit.WEST to 2,PadBit.NORTH to 3,PadBit.L1 to 4,PadBit.R1 to 5,PadBit.L2 to 6,PadBit.R2 to 7,
 PadBit.SELECT to 8,PadBit.START to 9,PadBit.L3 to 10,PadBit.R3 to 11,PadBit.UP to 12,PadBit.DOWN to 13,PadBit.LEFT to 14,PadBit.RIGHT to 15,PadBit.GUIDE to 16,
 PadBit.TOUCHPAD to PadButton.TOUCH,PadBit.MISC to PadButton.MUTE)

/** A local controller's state as a page reading: canonical [bits] and the d-pad as buttons, LT and RT from the analog [triggers]. */
fun padReadingOf(bits:Int,triggers:FloatArray,dpad:IntArray,sticks:FloatArray):PadReading {
 val b=FloatArray(PadButton.MUTE+1)
 // LT and RT are the analog value only: the L2 and R2 bits are pressed early (a DualSense's own key, or past an eighth of the axis) and would read as a full pull.
 for((bit,i) in PAD_PLACE)if(bit<PadBit.UP&&bit!=PadBit.L2&&bit!=PadBit.R2&&bits shr bit and 1==1)b[i]=1f
 b[PadButton.LT]=triggers[0];b[PadButton.RT]=triggers[1]
 if(dpad[1]<0)b[PadButton.UP]=1f;if(dpad[1]>0)b[PadButton.DOWN]=1f;if(dpad[0]<0)b[PadButton.LEFT]=1f;if(dpad[0]>0)b[PadButton.RIGHT]=1f
 return PadReading(b,sticks)
}

/** A repeat of a key pressed at [downAt] (0 once its hold fired) that has been down for a second. */
fun holdReached(down:Boolean,repeatCount:Int,downAt:Long,now:Long)=down&&repeatCount>0&&downAt>0&&now-downAt>=1000

/** Rumble steps in order: strong and light motor (0 to 1), then how long (ms). As on the desktop. */
val RUMBLE_PATTERNS:List<Pair<String,List<Triple<Float,Float,Int>>>> = listOf(
 "Heavy" to listOf(Triple(1f,0f,800)),
 "Light" to listOf(Triple(0f,1f,800)),
 "Burst" to listOf(Triple(1f,1f,150),Triple(0f,0f,120),Triple(1f,1f,150),Triple(0f,0f,120),Triple(1f,1f,150)),
 "Pulse" to listOf(Triple(1f,0f,300),Triple(0f,1f,300),Triple(1f,0f,300),Triple(0f,1f,300)),
)
/** A host's live reading (`GET /mygs/v1/controllers/<id>/test`), clamped to the ranges it promises. */
fun parseReading(j:JSONObject):PadReading {
 val list=j.optJSONArray("buttons")
 val b=FloatArray(maxOf(STANDARD_BUTTONS,minOf(ALL_BUTTONS,list?.length()?:0)))
 list?.let{for(i in b.indices)b[i]=it.optDouble(i,0.0).toFloat().coerceIn(0f,1f)}
 fun axes(a:JSONArray?)=FloatArray(4).also{f->a?.let{for(i in 0 until minOf(4,it.length()))f[i]=it.optDouble(i,0.0).toFloat().coerceIn(-1f,1f)}}
 val trail=j.optJSONArray("trail")?.let{t->(0 until minOf(t.length(),480)).map{axes(t.optJSONArray(it))}}?:emptyList()
 val touches=j.optJSONArray("touches")?.let{t->(0 until minOf(t.length(),2)).map{i->t.optJSONObject(i)?.let{Touch(it.optDouble("x").toFloat().coerceIn(0f,1f),it.optDouble("y").toFloat().coerceIn(0f,1f))}}}?:emptyList()
 val gyro=j.optJSONArray("gyro")?.takeIf{it.length()==3}?.let{g->FloatArray(3){g.optDouble(it,0.0).toFloat()}}
 return PadReading(b,axes(j.optJSONArray("axes")),trail,touches,gyro)
}
