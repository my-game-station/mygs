package app.mygs.core.stream

import app.mygs.core.hosts.PairedHost
import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.core.settings.ClientSettings
import app.mygs.receiver.HapticActuator
import app.mygs.receiver.HapticPattern
import app.mygs.receiver.HapticRouter
import org.json.JSONObject

internal object NoHaptics:HapticActuator {
 override val available=false
 override val amplitudeControl=false
 override fun play(pattern:HapticPattern){}
 override fun cancel(){}
}

/**
 * A [StreamPlayer] without a host: what it sends is kept in [sent], a playback rebuild in [rebuilt], and the start
 * after a restart in [begun] (it takes the next session generation, as a real start does).
 */
internal class TestPlayer(val settings:ClientSettings?=null):StreamPlayer(HapticRouter(NoHaptics){0L},{settings?.let{StreamSetup.attach(it)}?:JSONObject()},{settings}) {
 class Begun(val host:PairedHost,val title:Title,val game:Game,val plan:Relaunch)
 val sent=mutableListOf<JSONObject>()
 val rebuilt=mutableListOf<StreamSetup.Playback>()
 val begun=mutableListOf<Begun>()
 var gen=1L
 val types get()=sent.map{it.getString("type")}
 override fun send(action:JSONObject){sent.add(JSONObject(action.toString()))}
 var acceptPadArrival=true
 override fun queuePadArrival(json:String):Boolean {
  if(acceptPadArrival)sent.add(JSONObject(json))
  return acceptPadArrival
 }
 override fun liveCommand(json:String)=true.also{sent.add(JSONObject(json))}
 override fun rebuildPlayback(choices:StreamSetup.Playback){rebuilt.add(choices)}
 override fun supportsLiveMode(width:Int,height:Int,fps:Int)=true
 override fun begin(host:PairedHost,title:Title,game:Game,plan:Relaunch){
  begun.add(Begun(host,title,game,plan))
  adopt(++gen,host,plan.playingDisplay)
  phase=Phase.Starting(title,game,"Starting")
  startRequest(game,plan.playingDisplay,plan.options)
 }
 /** Playing [game] on [HOST], attached, as after a start with [DISPLAY]. */
 fun playing(game:Game=GAME):TestPlayer {
  adopt(gen,HOST,JSONObject(DISPLAY))
  phase=Phase.Playing(TITLE,game)
  return this
 }
 /** The stream reply of an attach: the facts of the picture that plays. */
 fun attached(codec:String="hevc",width:Int=1920,height:Int=1080,fps:Int=60){
  control("""{"ok":true,"mygs_action":"stream","session_id":"s","media_state":"streaming","video":{"codec":"$codec","width":$width,"height":$height,"fps":$fps}}""")
 }
 companion object {
  val HOST=PairedHost("h","Den","127.0.0.1:1",byteArrayOf(1))
  val GAME=Game("h","1".repeat(64),"Hades","name:hades",true,true,true,"steam",false)
  val TITLE=Title("name:hades","Hades",listOf(GAME))
  /** A launch's request whose attach choices are Settings' defaults. */
  const val DISPLAY="""{"current":[1920,1080],"supported":[[1920,1080,60]],"codecs":["h264"],"hdr":false,"bitrate_kbps":null,"adaptive_bitrate":true,"audio_codec":"opus","fec":true,"fec_adaptive":true}"""
 }
}
