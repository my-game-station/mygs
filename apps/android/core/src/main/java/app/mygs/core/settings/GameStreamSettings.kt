package app.mygs.core.settings

import android.content.SharedPreferences
import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.core.virtual.gameDefaultKey
import app.mygs.core.virtual.gameDefaultLookups

/**
 * A game's own play overlay values on this device: Settings hold the
 * defaults, a game keeps only the values changed for it, saved under its [gameDefaultKey] in [store]
 * ("game_settings"). The host the game is on keeps them too ([HostGameValues]); [store] is the cache the views read.
 */
class GameStreamSettings(private val store:SharedPreferences,private val defaults:SharedPreferences,private val tv:Boolean=false){
 /** Told of each change made through a view with a host copy ([forGame]): the game, that copy and the pref keys changed. */
 var changed:((Title,Game,Set<String>)->Unit)?=null

 /** The key a game's values are under: the first of its lookups that has any (an older key), else its default key. */
 private fun keyFor(title:Title)=gameDefaultLookups(title).firstOrNull(::custom)?:gameDefaultKey(title)
 private fun custom(key:String)=KEYS.any{store.contains(entry(key,it))}

 /** [title]'s values: each one changed for it, else the default. A change made through it is saved for this game only and reported for [copy]. */
 fun forGame(title:Title,copy:Game?=null):ClientSettings=ClientSettings(Overlay(keyFor(title)){keys->copy?.let{changed?.invoke(title,it,keys)}},tv=tv)
 /** Any value is changed for [title]. */
 fun custom(title:Title)=gameDefaultLookups(title).any(::custom)
 /** The Settings row [row] ([ROWS]) has a value changed for [title]. */
 fun custom(title:Title,row:String)=ROW_KEYS[row]?.let{p->gameDefaultLookups(title).any{store.contains(entry(it,p))}}==true
 /** Use defaults: every value [title] has of its own goes, or only [row]'s, under each of its keys. */
 fun reset(title:Title,row:String?=null){
  val keys=if(row==null)KEYS else setOfNotNull(ROW_KEYS[row])
  val e=store.edit();gameDefaultLookups(title).forEach{k->keys.forEach{e.remove(entry(k,it))}};e.apply()
 }
 /** [title]'s own values by pref key. */
 fun values(title:Title):Map<String,Any?> {val k=keyFor(title);val all=store.all;return KEYS.filter{store.contains(entry(k,it))}.associateWith{all[entry(k,it)]}}
 /** A change here and what is noted beside it are one step for [replace], which runs on another thread. */
 private val turn=Any()
 fun <T> together(body:()->T):T=synchronized(turn,body)
 /** [title]'s own values become exactly [values] (pref keys of [KEYS]; Int, Boolean or String), with what [own] says over them (null: back to the general setting). */
 fun replace(title:Title,values:Map<String,Any?>,own:()->Map<String,Any?> = {emptyMap()})=together{
  val mine=values+own()
  val e=store.edit()
  gameDefaultLookups(title).forEach{k->KEYS.forEach{e.remove(entry(k,it))}}
  val k=gameDefaultKey(title)
  mine.filterKeys{it in KEYS}.forEach{(p,v)->when(v){is Int->e.putInt(entry(k,p),v);is Boolean->e.putBoolean(entry(k,p),v);is String->e.putString(entry(k,p),v)}}
  e.apply()
 }
 /** A line kept beside the values; empty when none ([HostGameValues] keeps what a host has not taken yet). */
 fun noted(name:String)=store.getString(name,null).orEmpty()
 fun note(name:String,line:String){if(line.isEmpty())store.edit().remove(name).apply() else store.edit().putString(name,line).apply()}
 /** A flag kept beside the values ([HostGameValues] marks a migrated host copy). */
 fun marked(name:String)=store.getBoolean(name,false)
 fun mark(name:String,on:Boolean=true){if(on)store.edit().putBoolean(name,true).apply() else store.edit().remove(name).apply()}

 /** Reads a game's own value where it has one, else the default; a game value's change is saved for the game, any other goes to the defaults. */
 private inner class Overlay(private val game:String,private val wrote:(Set<String>)->Unit):SharedPreferences{
  private fun own(k:String?)=k!=null&&k in KEYS
  private fun mine(k:String?)=own(k)&&store.contains(entry(game,k!!))
  override fun getAll():MutableMap<String,*> = HashMap<String,Any?>(defaults.all).apply{KEYS.forEach{k->if(mine(k))put(k,store.all[entry(game,k)])}}
  override fun getString(k:String?,d:String?)=if(mine(k))store.getString(entry(game,k!!),d) else defaults.getString(k,d)
  override fun getStringSet(k:String?,d:MutableSet<String>?)=defaults.getStringSet(k,d)
  override fun getInt(k:String?,d:Int)=if(mine(k))store.getInt(entry(game,k!!),d) else defaults.getInt(k,d)
  override fun getLong(k:String?,d:Long)=defaults.getLong(k,d)
  override fun getFloat(k:String?,d:Float)=defaults.getFloat(k,d)
  override fun getBoolean(k:String?,d:Boolean)=if(mine(k))store.getBoolean(entry(game,k!!),d) else defaults.getBoolean(k,d)
  override fun contains(k:String?)=mine(k)||defaults.contains(k)
  override fun registerOnSharedPreferenceChangeListener(l:SharedPreferences.OnSharedPreferenceChangeListener?){}
  override fun unregisterOnSharedPreferenceChangeListener(l:SharedPreferences.OnSharedPreferenceChangeListener?){}
  override fun edit():SharedPreferences.Editor=object:SharedPreferences.Editor{
   private val g=store.edit();private val d=defaults.edit();private val touched=HashSet<String>()
   private fun game(k:String?)=own(k).also{if(it)touched+=k!!}
   override fun putString(k:String?,v:String?)=apply{if(game(k))g.putString(entry(this@Overlay.game,k!!),v) else d.putString(k,v)}
   override fun putStringSet(k:String?,v:MutableSet<String>?)=apply{d.putStringSet(k,v)}
   override fun putInt(k:String?,v:Int)=apply{if(game(k))g.putInt(entry(this@Overlay.game,k!!),v) else d.putInt(k,v)}
   override fun putLong(k:String?,v:Long)=apply{d.putLong(k,v)}
   override fun putFloat(k:String?,v:Float)=apply{d.putFloat(k,v)}
   override fun putBoolean(k:String?,v:Boolean)=apply{if(game(k))g.putBoolean(entry(this@Overlay.game,k!!),v) else d.putBoolean(k,v)}
   override fun remove(k:String?)=apply{if(game(k))g.remove(entry(this@Overlay.game,k!!)) else d.remove(k)}
   // Never clears the defaults from a game's view.
   override fun clear()=apply{KEYS.forEach{g.remove(entry(this@Overlay.game,it))};touched+=KEYS}
   private fun told(){if(touched.isNotEmpty())wrote(touched.toSet());touched.clear()}
   override fun commit()=together{(g.commit()&&d.commit()).also{told()}}
   override fun apply()=together{g.apply();d.apply();told()}
  }
 }

 companion object {
  /**
   * The Settings rows (core/settings/Pages.kt) whose saved value a game can have of its own, and the [ClientSettings]
   * pref key each edits: every play overlay row with a saved value. Automatic bitrate and Bitrate share one.
   */
  val ROW_KEYS=mapOf(
   "picture:resolution" to "resolution","picture:fps" to "fps","picture:hdr" to "hdr","app:picture_fit" to "picture_fit",
   "streaming:frame_pacing" to "frame_pacing","streaming:match_refresh" to "match_refresh_mode",
   "streaming:auto_bitrate" to "bitrate_mbps","streaming:bitrate" to "bitrate_mbps","streaming:max_bitrate" to "max_bitrate_mbps",
   "streaming:codec" to "codec","streaming:latency" to "latency","streaming:chroma" to "chroma","streaming:fec" to "fec",
   "streaming:stream_audio" to "stream_audio","streaming:audio_channels" to "audio_channels","streaming:microphone" to "microphone",
   "streaming:audio" to "audio_codec","streaming:system_audio_effects" to "system_audio_effects","streaming:audio_frame" to "audio_frame",
   "app:deadzone" to "deadzone","app:swap_face_buttons" to "swap_face_buttons","app:capture_mouse" to "capture_mouse",
   "app:touch_mode" to "touch_mode","app:touch_sensitivity" to "touch_sensitivity",
   "app:stats" to "stats","app:stats_position" to "stats_position","streaming:stats_overlay" to "stats_overlay",
  )
  /** The [ClientSettings] keys a game can have of its own. */
  val KEYS=ROW_KEYS.values.toSet()
  /** The Settings rows that edit a value of [KEYS]: in the play overlay and the game page's More they are the game's own. */
  val ROWS=ROW_KEYS.keys
  private fun entry(game:String,key:String)="$game#$key"
 }
}
