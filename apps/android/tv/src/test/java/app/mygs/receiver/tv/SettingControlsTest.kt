package app.mygs.receiver.tv

import app.mygs.ui.R
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import app.mygs.ui.*

class SettingControlsTest {

 @Test fun sections_take_the_desktops_icons(){
  assertEquals(R.drawable.ic_palette,sectionIcon("look"));assertEquals(R.drawable.ic_volume_2,sectionIcon("sounds"))
  assertEquals(R.drawable.ic_monitor,sectionIcon("display"));assertEquals(R.drawable.ic_volume_2,sectionIcon("audio"))
  assertEquals(R.drawable.ic_radio,sectionIcon("delivery"));assertEquals(R.drawable.ic_gamepad_2,sectionIcon("pad Controller"))
  assertEquals(R.drawable.ic_sliders_horizontal,sectionIcon("video"));assertEquals(R.drawable.ic_sliders_horizontal,sectionIcon("host-output"))
  assertEquals(R.drawable.store_kytyps5,emulatorLogo("kytyps5"));assertEquals(null,emulatorLogo("other"))
 }
}
