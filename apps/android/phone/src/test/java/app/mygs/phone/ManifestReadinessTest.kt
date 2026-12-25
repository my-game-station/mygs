package app.mygs.phone

import org.junit.Assert.*
import org.junit.Test
import java.io.File

/** A Chromebook or a tablet without a touchscreen or Wi-Fi must be able to install the phone APK and resize it. */
class ManifestReadinessTest {
 private val root=File(System.getProperty("user.dir"))
 // The manifests that merge into the APK (:core and :ui-common are empty).
 private val app=File(root,"src/main/AndroidManifest.xml").readText()
 private val merged=app+File(root,"../receiver/src/main/AndroidManifest.xml").readText()

 @Test fun no_hardware_feature_is_required() {
  val features=Regex("<uses-feature[^>]*>").findAll(merged).map{it.value}.toList()
  for(f in features) assertTrue("required: $f",f.contains("android:required=\"false\""))
  // Features a permission or the landscape activity would otherwise imply as required.
  for(name in listOf("touchscreen","wifi","bluetooth","usb.host","screen.landscape"))
   assertTrue("android.hardware.$name is not declared",features.any{it.contains("\"android.hardware.$name\"")})
 }

 @Test fun the_window_resizes_and_keeps_its_state_with_a_keyboard_or_mouse() {
  assertTrue(app.contains("android:resizeableActivity=\"true\""))
  val changes=Regex("android:configChanges=\"([^\"]*)\"").find(app)!!.groupValues[1].split("|")
  for(change in listOf("screenSize","smallestScreenSize","screenLayout","keyboard","keyboardHidden","navigation"))
   assertTrue("configChanges lacks $change",change in changes)
 }

 @Test fun a_web_page_cannot_open_a_play_link() {
  // Shortcuts and home programs send explicit intents with the install's key (LinkKey): no filter lets a browser or another app send one.
  assertFalse(app.contains("android:scheme=\"mygs\""))
  assertFalse(merged.contains("android.intent.category.BROWSABLE"))
 }
}
