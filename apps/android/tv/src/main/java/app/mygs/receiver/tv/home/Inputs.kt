package app.mygs.receiver.tv

import android.content.Context
import android.content.Intent
import android.media.tv.TvContract
import android.media.tv.TvInputInfo
import android.media.tv.TvInputManager
import android.os.Handler
import android.os.Looper
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.buffer
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.map
import app.mygs.receiver.R

/** One of the TV's own inputs (HDMI, AV and the like) on the Inputs row; [place] orders the row. */
data class HomeInput(val id:String,val label:String,val connected:Boolean,val place:Int,val type:Int)

/** The last complete scan, including an empty scan, lives in the same private prefs as Apps. */
internal fun keepInputs(inputs:List<HomeInput>)=org.json.JSONArray().apply{
 inputs.forEach{put(org.json.JSONArray(listOf(it.id,it.label,it.connected,it.place,it.type)))}
}.toString()

internal fun restoreInputs(saved:String?):List<HomeInput>?=saved?.let{
 runCatching{
  val rows=org.json.JSONArray(it)
  List(rows.length()){i->
   val row=rows.getJSONArray(i)
   HomeInput(row.getString(0),row.getString(1),row.getBoolean(2),row.getInt(3),row.getInt(4))
  }
 }.getOrNull()
}

internal fun needsStartupInputScan(showInputs:Boolean,kept:List<HomeInput>?)=showInputs&&kept==null
internal fun inputScans(changes:Flow<Unit>,scan:()->List<HomeInput>)=changes.map{scan()}.flowOn(Dispatchers.IO)

internal fun inputIcon(type:Int):Int=when(type){
 TvInputInfo.TYPE_HDMI->R.drawable.ic_port_hdmi
 TvInputInfo.TYPE_DISPLAY_PORT->R.drawable.ic_port_displayport
 TvInputInfo.TYPE_COMPOSITE->R.drawable.ic_port_composite
 TvInputInfo.TYPE_COMPONENT->R.drawable.ic_port_component
 TvInputInfo.TYPE_SVIDEO->R.drawable.ic_port_s_video
 TvInputInfo.TYPE_SCART->R.drawable.ic_port_scart
 TvInputInfo.TYPE_VGA->R.drawable.ic_port_vga
 TvInputInfo.TYPE_DVI->R.drawable.ic_port_dvi
 TvInputInfo.TYPE_TUNER->R.drawable.ic_port_antenna
 else->R.drawable.ic_port_generic
}

/** The TV's own name for an input when the owner gave one, else "HDMI 2", "AV" and so on. */
fun inputLabel(type:Int,hdmiPort:Int?,custom:String?):String=custom?.takeIf{it.isNotBlank()}?:when(type){
 TvInputInfo.TYPE_HDMI->if(hdmiPort!=null)"HDMI $hdmiPort" else "HDMI"
 TvInputInfo.TYPE_COMPOSITE->"AV"
 TvInputInfo.TYPE_COMPONENT->"Component"
 TvInputInfo.TYPE_SVIDEO->"S-Video"
 TvInputInfo.TYPE_SCART->"SCART"
 TvInputInfo.TYPE_VGA->"VGA"
 TvInputInfo.TYPE_DVI->"DVI"
 TvInputInfo.TYPE_DISPLAY_PORT->"DisplayPort"
 else->"Input"
}

/** HDMI ports first by number, then the other inputs. */
fun inputPlace(type:Int,hdmiPort:Int?)=if(type==TvInputInfo.TYPE_HDMI)hdmiPort?:50 else 100+type

/** HDMI port numbers by input id: the TV numbers them in the order of the hardware id's last number. */
fun hdmiPorts(ids:List<String>):Map<String,Int> =
 ids.sortedBy{id->Regex("(\\d+)$").find(id)?.value?.toIntOrNull()?:Int.MAX_VALUE}.withIndex().associate{(i,id)->id to i+1}

fun visibleInputs(all:List<HomeInput>,hidden:Set<String>)=all.filter{it.id !in hidden}.sortedBy{it.place}

/** The TV's inputs from Android's TV input framework; a device without one (a box, the emulator) has none. */
class TvInputs(private val context:Context){
 private val manager=context.getSystemService(Context.TV_INPUT_SERVICE) as? TvInputManager

 fun list():List<HomeInput>{
  val inputs=runCatching{manager?.tvInputList}.getOrNull().orEmpty().filter{it.isPassthroughInput&&it.parentId==null}
  val ports=hdmiPorts(inputs.filter{it.type==TvInputInfo.TYPE_HDMI}.map{it.id})
  return inputs.map{i->
   val port=ports[i.id]
   HomeInput(i.id,inputLabel(i.type,port,runCatching{i.loadCustomLabel(context)?.toString()}.getOrNull()),
    runCatching{manager?.getInputState(i.id)==TvInputManager.INPUT_STATE_CONNECTED}.getOrDefault(false),inputPlace(i.type,port),i.type)
  }
 }

 /** Register before the first scan on each resume, so a change during that scan is read again. */
 val changes:Flow<Unit> =callbackFlow{
  val callback=object:TvInputManager.TvInputCallback(){
   override fun onInputAdded(inputId:String){trySend(Unit)}
   override fun onInputRemoved(inputId:String){trySend(Unit)}
   override fun onInputUpdated(inputId:String){trySend(Unit)}
   override fun onTvInputInfoUpdated(inputInfo:TvInputInfo){trySend(Unit)}
   override fun onInputStateChanged(inputId:String,state:Int){trySend(Unit)}
  }
  manager?.registerCallback(callback,Handler(Looper.getMainLooper()))
  trySend(Unit)
  awaitClose{manager?.unregisterCallback(callback)}
 }.buffer(Channel.CONFLATED)

 /** Shows the input full screen, as the TV's own input switcher does. */
 fun open(id:String){
  runCatching{context.startActivity(Intent(Intent.ACTION_VIEW,TvContract.buildChannelUriForPassthroughInput(id)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))}
 }
}
