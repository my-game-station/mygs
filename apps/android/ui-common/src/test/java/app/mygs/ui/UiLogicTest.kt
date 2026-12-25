package app.mygs.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.core.pads.*

class UiLogicTest {
 @Test fun keyboard_rows_fill_the_case_evenly(){
  for(row in KEY_ROWS){
   val w=keyWidths(row)
   assertEquals(KEYS_WIDTH,w.sum()+KEY_GAP*(w.size-1),0.01f)
   assertTrue(w.all{it>8f})
  }
  // The case is 10..172 in the 240-wide view: keys keep a 10-unit margin each side.
  assertEquals(172f-10f,KEY_LEFT+KEYS_WIDTH,0.01f)
 }

 @Test fun only_controllers_with_buttons_and_sticks_count(){
  assertTrue(isPad(0x01000511))   // DualSense on a Xiaomi TV
  assertFalse(isPad(0x01000311))  // its remote: sticks reported, no gamepad buttons
  assertFalse(isPad(0x00000701))
 }

 @Test fun the_test_page_reads_the_virtual_device_only_for_the_one_attached_pad(){
  assertTrue(padOwns(7,7){null})
  assertTrue(padOwns(7,-1){7})       // this TV sends the pad's events from device -1
  assertFalse(padOwns(7,-1){null})   // two pads attached: -1 cannot be told apart
  assertFalse(padOwns(7,-1){9})
  assertFalse(padOwns(7,9){7})
  assertFalse(padOwns(-1,-1){-1})    // no page open
 }

 @Test fun cues_are_valid_short_wav_files(){
  for(cue in Cue.entries){
   val pcm=Sounds.samples(cue)
   assertTrue(pcm.size in 1..Sounds.RATE/4)
   val wav=Sounds.wav(pcm)
   assertEquals("RIFF",String(wav,0,4));assertEquals("WAVE",String(wav,8,4))
   assertEquals(44+pcm.size*2,wav.size)
  }
 }

 @Test fun a_valid_cached_cue_needs_no_synthesis_and_a_short_one_is_rebuilt(){
  val folder=kotlin.io.path.createTempDirectory().toFile()
  try{
   for(cue in Cue.entries){
    val file=java.io.File(folder,cue.name)
    val expected=Sounds.wav(Sounds.samples(cue))
    file.writeBytes(expected)
    Sounds.ensureCue(file,cue){error("Cached cue synthesized")}
    file.writeBytes(expected.copyOf(expected.size-1))
    Sounds.ensureCue(file,cue)
    assertTrue(expected.contentEquals(file.readBytes()))
   }
  }finally{folder.deleteRecursively()}
 }

 @Test fun controller_families_follow_the_hosts_rules(){
  assertEquals("dualsense",padFamily(0x054c,0x0ce6,"Wireless Controller"))
  assertEquals("dualsense_edge",padFamily(0x054c,0x0df2,""))
  assertEquals("dualshock4",padFamily(0x054c,0x09cc,""))
  assertEquals("xbox_360",padFamily(0x045e,0x028e,""))
  assertEquals("xbox_one",padFamily(0x045e,0x02ea,""))
  assertEquals("xbox_series",padFamily(0x045e,0x0b13,""))
  assertEquals("switch_pro",padFamily(0x057e,0x2009,""))
  assertEquals("steam",padFamily(0x28de,0x1205,""))
  assertEquals("saitake_7011",padFamily(0x1234,0x0001,"Gamepad GC-Pad"))
  assertEquals("generic",padFamily(0x1234,0x0001,"Pad"))
  for(f in FAMILY_NAMES.keys)assertTrue(f,f in PAD_MODELS)
  for((kind,name) in mapOf("dualshock4" to "DualShock 4","dualsense_edge" to "DualSense Edge","switch_pro" to "Switch Pro")){
   assertEquals(kind,PAD_FAMILY[kind]);assertEquals(name,PAD_NAME[kind])
   assertTrue(kind in PAD_MODELS)
  }
  assertEquals("generic",parseHostPads("""{"pads":[{"id":"1","family":"bogus"}]}""")[0].family)
  assertEquals("dualsense",parseHostPads("""{"pads":[{"id":"1","family":"dualsense"}]}""")[0].family)
 }

 /** Every spelling a host or a store uses finds its logo; a source without one has none, so its badge or the controller shows. */
 @Test fun each_store_and_our_emulators_have_a_logo(){
  for((logo,names) in mapOf(R.drawable.store_steam to listOf("steam"),R.drawable.store_epicgames to listOf("epic","Epic Games","epicgamesstore"),
   R.drawable.store_gog to listOf("gog"),R.drawable.store_amazon to listOf("Amazon","amazon_games"),
   R.drawable.store_kytyps5 to listOf("ps5","kytyps5","KytyPS5"),R.drawable.store_astroport to listOf("astroport","AstroPort")))for(n in names)assertEquals(n,logo,storeLogo(n))
  assertEquals(null,storeLogo("ppsspp"));assertEquals(null,storeLogo("local"))
  // Without colour for a game that is not installed: six more drawings, and still none for another source.
  val plain=listOf("steam","epic","gog","amazon","ps5","astroport").map{storeLogo(it,false)}
  assertEquals(listOf(R.drawable.store_steam_plain,R.drawable.store_epicgames_plain,R.drawable.store_gog_plain,R.drawable.store_amazon_plain,R.drawable.store_kytyps5_plain,R.drawable.store_astroport_plain),plain)
  assertEquals(null,storeLogo("local",false))
 }

 @Test fun a_trigger_presses_above_six_tenths_and_lets_go_below_three(){
  assertFalse(triggerHeld(false,0.6f));assertTrue(triggerHeld(false,0.61f))
  assertTrue(triggerHeld(true,0.3f));assertFalse(triggerHeld(true,0.29f))
 }

 @Test fun trigger_axes_become_l2_and_r2_once_per_press_unless_the_device_sends_its_own(){
  val L2=android.view.KeyEvent.KEYCODE_BUTTON_L2;val R2=android.view.KeyEvent.KEYCODE_BUTTON_R2
  val t=TriggerKeys()
  assertEquals(listOf(L2 to true),t.motion(-1,0.9f,0f))
  // Held in between: nothing more, then one release.
  assertEquals(emptyList<Pair<Int,Boolean>>(),t.motion(-1,0.4f,0.5f))
  assertEquals(listOf(L2 to false,R2 to true),t.motion(-1,0.1f,0.7f))
  assertFalse(t.key(-1,android.view.KeyEvent.KEYCODE_BUTTON_A))
  // The device sends its own R2 while the axis press stands for it: that key is dropped, the held press is released, and later presses are its own.
  assertTrue(t.key(-1,R2))
  assertEquals(listOf(R2 to false),t.motion(-1,0f,0f))
  assertEquals(emptyList<Pair<Int,Boolean>>(),t.motion(-1,1f,1f))
  assertFalse(t.key(-1,L2))
  // Another device is read on its own.
  assertEquals(listOf(R2 to true),t.motion(7,0f,1f))
 }
}

/** In-memory SharedPreferences for JVM tests. */
class FakePrefs:android.content.SharedPreferences {
 val map=mutableMapOf<String,Any?>()
 override fun getAll()=map
 override fun getString(k:String,d:String?)=map[k] as String? ?:d
 override fun getStringSet(k:String,d:MutableSet<String>?)=d
 override fun getInt(k:String,d:Int)=map[k] as Int? ?:d
 override fun getLong(k:String,d:Long)=map[k] as Long? ?:d
 override fun getFloat(k:String,d:Float)=map[k] as Float? ?:d
 override fun getBoolean(k:String,d:Boolean)=map[k] as Boolean? ?:d
 override fun contains(k:String)=k in map
 override fun registerOnSharedPreferenceChangeListener(l:android.content.SharedPreferences.OnSharedPreferenceChangeListener?){}
 override fun unregisterOnSharedPreferenceChangeListener(l:android.content.SharedPreferences.OnSharedPreferenceChangeListener?){}
 override fun edit()=object:android.content.SharedPreferences.Editor{
  override fun putString(k:String,v:String?)=apply{map[k]=v}
  override fun putStringSet(k:String,v:MutableSet<String>?)=this
  override fun putInt(k:String,v:Int)=apply{map[k]=v}
  override fun putLong(k:String,v:Long)=apply{map[k]=v}
  override fun putFloat(k:String,v:Float)=apply{map[k]=v}
  override fun putBoolean(k:String,v:Boolean)=apply{map[k]=v}
  override fun remove(k:String)=apply{map.remove(k)}
  override fun clear()=apply{map.clear()}
  override fun commit()=true
  override fun apply(){}
 }
 /** Before Start test and after a held East the controller under test navigates; only during the test does the page take it whole. */
 @Test fun the_test_page_takes_the_pad_only_while_a_test_runs(){
  val m=LocalPadMonitor();m.deviceId=7
  assertFalse(m.owns(7))
  m.capturing=true
  assertTrue(m.owns(7));assertFalse(m.owns(9))
  m.reset()
  assertFalse(m.capturing);assertFalse(m.owns(7))
  assertEquals("Circle",finishKey("dualsense"));assertEquals("Circle",finishKey("dualshock4"))
  // The East button by its own name: A on a Switch Pro, 2 on a generic pad.
  assertEquals("B",finishKey("xbox_series"));assertEquals("A",finishKey("switch_pro"));assertEquals("2",finishKey("generic"))
 }
 /** Finishing forgets what was held (its release is swallowed, never read), so nothing stays lit and the next test starts clean. */
 @Test fun finishing_a_test_forgets_what_was_held(){
  val m=LocalPadMonitor();m.deviceId=7
  m.start();assertTrue(m.capturing)
  m.finish()
  assertFalse(m.capturing);assertFalse(m.owns(7));assertTrue(m.reading.buttons.all{it==0f})
  m.start();assertTrue(m.owns(7))
 }
 /** A renamed key's fallback (A selects, B is Back) covers a whole press or none of it, as Android's own does. */
 @Test fun a_renamed_key_falls_back_for_the_whole_press_or_not_at_all(){
  val A=android.view.KeyEvent.KEYCODE_BUTTON_A
  // Nothing took the down: the fallback gets the down, its repeats and the release.
  assertEquals(MenuKeys.FALLBACK,MenuKeys.fallbackStep(3,A,true,0,false))
  assertEquals(MenuKeys.FALLBACK,MenuKeys.fallbackStep(3,A,true,1,true))
  assertEquals(MenuKeys.FALLBACK,MenuKeys.fallbackStep(3,A,false,0,false))
  // A screen took the down: no lone fallback release.
  assertEquals(MenuKeys.NO_FALLBACK,MenuKeys.fallbackStep(3,A,true,0,true))
  assertEquals(MenuKeys.NO_FALLBACK,MenuKeys.fallbackStep(3,A,false,0,false))
  // The down fell back but a screen took the release: the fallback is released canceled, never left pressed.
  MenuKeys.fallbackStep(4,A,true,0,false)
  assertEquals(MenuKeys.FALLBACK_CANCELED,MenuKeys.fallbackStep(4,A,false,0,true))
 }
 /** A pad whose triggers are axes pages by the axis: its digital L2 and R2, down at the lightest touch, are dropped. */
 @Test fun a_pad_with_trigger_axes_pages_by_the_axis_not_its_light_digital_key(){
  val L2=android.view.KeyEvent.KEYCODE_BUTTON_L2
  val t=TriggerKeys()
  assertTrue(t.key(5,L2){true})
  assertEquals(emptyList<Pair<Int,Boolean>>(),t.motion(5,0.2f,0f))
  assertEquals(listOf(L2 to true),t.motion(5,0.7f,0f))
 }
}
