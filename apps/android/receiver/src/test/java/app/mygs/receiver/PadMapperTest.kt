package app.mygs.receiver
import android.view.KeyEvent
import android.view.MotionEvent
import org.junit.Assert.*
import org.junit.Test
class PadMapperTest {
 private fun axes(vararg a:Pair<Int,Float>)=mapOf(MotionEvent.AXIS_X to -1f,MotionEvent.AXIS_Y to -1f,MotionEvent.AXIS_HAT_X to -1f,MotionEvent.AXIS_HAT_Y to -1f)+a
 private val centred=arrayOf(MotionEvent.AXIS_Z to -1f,MotionEvent.AXIS_RZ to -1f,MotionEvent.AXIS_RX to -1f,MotionEvent.AXIS_RY to -1f)
 /** The owner's Xbox Wireless Controller over Bluetooth: sticks on X, Y, Z, RZ, triggers on BRAKE and GAS. */
 private val xbox=PadDevice(0x045e,0x0b13,"Xbox Wireless Controller",axes(MotionEvent.AXIS_Z to -1f,MotionEvent.AXIS_RZ to -1f,MotionEvent.AXIS_BRAKE to 0f,MotionEvent.AXIS_GAS to 0f))
 /** A DualSense with no kernel driver on the generic key layout (an Android 11 TV). */
 private val dualsenseReport=PadDevice(0x054c,0x0ce6,"Wireless Controller",axes(*centred),hasButtonC=true)
 /** A DualSense on the kernel's Sony driver but the generic key layout. */
 private val dualsenseDriver=PadDevice(0x054c,0x0ce6,"Sony Interactive Entertainment DualSense Wireless Controller",axes(*centred))
 /** A DualSense with its own key layout (Android 12 and later). */
 private val dualsenseNamed=PadDevice(0x054c,0x0ce6,"DualSense",axes(MotionEvent.AXIS_Z to -1f,MotionEvent.AXIS_RZ to -1f,MotionEvent.AXIS_LTRIGGER to 0f,MotionEvent.AXIS_RTRIGGER to 0f))
 private fun pad(d:PadDevice)=PadState(PadProfile(d))
 private fun PadState.read(vararg v:Pair<Int,Float>){val m=mapOf(*v);axes{m[it]?:0f}}
 private fun bit(vararg b:Int)=b.fold(0){acc,i->acc or (1 shl i)}

 @Test fun xboxUsesNamedTriggersAndTheZPairForTheRightStick(){
  val p=pad(xbox);assertEquals(PadLayout.STANDARD,p.profile.layout)
  p.read(MotionEvent.AXIS_X to 0.5f,MotionEvent.AXIS_Z to -0.7f,MotionEvent.AXIS_RZ to 0.6f,MotionEvent.AXIS_BRAKE to 0.1f,MotionEvent.AXIS_GAS to 1f,MotionEvent.AXIS_HAT_X to 1f,MotionEvent.AXIS_HAT_Y to -1f)
  assertArrayEquals(floatArrayOf(0.5f,0f),p.left,0f);assertArrayEquals(floatArrayOf(-0.7f,0.6f),p.right,0f)
  assertArrayEquals(floatArrayOf(0.1f,1f),p.triggers,0f);assertArrayEquals(intArrayOf(1,-1),p.dpad)
  // The trigger button follows the axis past an eighth of its travel.
  assertEquals(bit(PadBit.R2),p.buttons)
  assertTrue(p.key(KeyEvent.KEYCODE_BUTTON_X,307,true));assertTrue(p.key(KeyEvent.KEYCODE_BUTTON_Y,308,true))
  assertEquals(bit(PadBit.WEST,PadBit.NORTH,PadBit.R2),p.buttons)
 }
 @Test fun xboxShareViewAndMenuUnderOtherNames(){
  val p=pad(xbox)
  assertTrue(p.key(KeyEvent.KEYCODE_UNKNOWN,167,true));assertTrue(p.key(KeyEvent.KEYCODE_BACK,158,true));assertTrue(p.key(KeyEvent.KEYCODE_MENU,139,true));assertTrue(p.key(KeyEvent.KEYCODE_BUTTON_MODE,316,true))
  assertEquals(bit(PadBit.MISC,PadBit.SELECT,PadBit.START,PadBit.GUIDE),p.buttons)
  assertTrue(p.key(KeyEvent.KEYCODE_MEDIA_RECORD,167,false));assertEquals(bit(PadBit.SELECT,PadBit.START,PadBit.GUIDE),p.buttons)
  assertFalse(p.key(KeyEvent.KEYCODE_VOLUME_UP,115,true))
 }
 @Test fun aRemoteKeepsBackAndMenu(){
  val remote=pad(PadDevice(0x1234,1,"Remote",emptyMap()))
  assertFalse(remote.key(KeyEvent.KEYCODE_BACK,158,true));assertFalse(remote.key(KeyEvent.KEYCODE_MENU,139,true));assertFalse(remote.key(KeyEvent.KEYCODE_MEDIA_RECORD,167,true))
  assertTrue(remote.key(KeyEvent.KEYCODE_BUTTON_A,304,true));assertEquals(bit(PadBit.SOUTH),remote.buttons)
 }
 @Test fun dualsenseInReportOrderOnTheGenericLayout(){
  val p=pad(dualsenseReport);assertEquals(PadLayout.SONY_REPORT,p.profile.layout)
  // What the generic layout calls each scan code, and the button it really is.
  val seen=listOf(KeyEvent.KEYCODE_BUTTON_A to PadBit.WEST,KeyEvent.KEYCODE_BUTTON_B to PadBit.SOUTH,KeyEvent.KEYCODE_BUTTON_C to PadBit.EAST,KeyEvent.KEYCODE_BUTTON_X to PadBit.NORTH,
   KeyEvent.KEYCODE_BUTTON_Y to PadBit.L1,KeyEvent.KEYCODE_BUTTON_Z to PadBit.R1,KeyEvent.KEYCODE_BUTTON_L1 to PadBit.L2,KeyEvent.KEYCODE_BUTTON_R1 to PadBit.R2,
   KeyEvent.KEYCODE_BUTTON_L2 to PadBit.SELECT,KeyEvent.KEYCODE_BUTTON_R2 to PadBit.START,KeyEvent.KEYCODE_BUTTON_SELECT to PadBit.L3,KeyEvent.KEYCODE_BUTTON_START to PadBit.R3,
   KeyEvent.KEYCODE_BUTTON_MODE to PadBit.GUIDE,KeyEvent.KEYCODE_BUTTON_THUMBL to PadBit.TOUCHPAD,KeyEvent.KEYCODE_BUTTON_THUMBR to PadBit.MISC)
  seen.forEachIndexed{i,(code,want)->assertEquals("scan ${304+i}",want,p.profile.bit(code,304+i))}
  // Right stick on Z and RZ; the triggers on RX and RY rest at -1.
  p.read(MotionEvent.AXIS_Z to 0.4f,MotionEvent.AXIS_RZ to -0.9f,MotionEvent.AXIS_RX to -1f,MotionEvent.AXIS_RY to 1f)
  assertArrayEquals(floatArrayOf(0.4f,-0.9f),p.right,0f);assertArrayEquals(floatArrayOf(0f,1f),p.triggers,0f)
  p.read(MotionEvent.AXIS_RX to 0f,MotionEvent.AXIS_RY to -1f);assertArrayEquals(floatArrayOf(0.5f,0f),p.triggers,0f)
 }
 @Test fun aTriggerRestingAtMinusOneIsNotHalfPressedBeforeItMoves(){
  val p=pad(dualsenseReport)
  // Android reports 0 for an axis that has not moved yet.
  p.read(MotionEvent.AXIS_X to 1f);assertArrayEquals(floatArrayOf(0f,0f),p.triggers,0f);assertEquals(0,p.buttons)
  p.read(MotionEvent.AXIS_RX to -1f,MotionEvent.AXIS_RY to 0.5f);assertArrayEquals(floatArrayOf(0f,0.75f),p.triggers,0f)
 }
 @Test fun dualsenseOnTheSonyDriverSwapsNorthAndWestBack(){
  val p=pad(dualsenseDriver);assertEquals(PadLayout.SONY_DRIVER,p.profile.layout)
  assertEquals(PadBit.SOUTH,p.profile.bit(KeyEvent.KEYCODE_BUTTON_A,304));assertEquals(PadBit.EAST,p.profile.bit(KeyEvent.KEYCODE_BUTTON_B,305))
  assertEquals(PadBit.NORTH,p.profile.bit(KeyEvent.KEYCODE_BUTTON_X,307));assertEquals(PadBit.WEST,p.profile.bit(KeyEvent.KEYCODE_BUTTON_Y,308))
  assertEquals(PadBit.L1,p.profile.bit(KeyEvent.KEYCODE_BUTTON_L1,310));assertEquals(PadBit.L3,p.profile.bit(KeyEvent.KEYCODE_BUTTON_THUMBL,317))
  // The Linux order: right stick on RX and RY, triggers on Z and RZ.
  p.read(MotionEvent.AXIS_RX to 0.3f,MotionEvent.AXIS_RY to 0.2f,MotionEvent.AXIS_Z to 1f,MotionEvent.AXIS_RZ to -1f)
  assertArrayEquals(floatArrayOf(0.3f,0.2f),p.right,0f);assertArrayEquals(floatArrayOf(1f,0f),p.triggers,0f)
 }
 @Test fun dualsenseWithItsOwnLayoutIsStandard(){
  val p=pad(dualsenseNamed);assertEquals(PadLayout.STANDARD,p.profile.layout)
  assertEquals(PadBit.WEST,p.profile.bit(KeyEvent.KEYCODE_BUTTON_X,304));assertEquals(PadBit.TOUCHPAD,p.profile.bit(KeyEvent.KEYCODE_BUTTON_1,317))
  p.read(MotionEvent.AXIS_Z to 0.5f,MotionEvent.AXIS_LTRIGGER to 0.6f);assertArrayEquals(floatArrayOf(0.5f,0f),p.right,0f);assertArrayEquals(floatArrayOf(0.6f,0f),p.triggers,0f)
  // A DualShock 4 in the same position is told the same way.
  assertEquals(PadLayout.SONY_REPORT,PadProfile(dualsenseReport.copy(product=0x09cc)).layout)
 }
 @Test fun aPadWithoutTriggerAxesPullsFullyOnItsTriggerButtons(){
  val p=pad(PadDevice(0x1234,1,"Pad",axes(MotionEvent.AXIS_Z to -1f,MotionEvent.AXIS_RZ to -1f)))
  assertTrue(p.profile.leftTriggers.isEmpty());assertEquals(MotionEvent.AXIS_Z,p.profile.rightX)
  p.key(KeyEvent.KEYCODE_BUTTON_R2,313,true);assertArrayEquals(floatArrayOf(0f,1f),p.triggers,0f);assertEquals(bit(PadBit.R2),p.buttons)
 }
 @Test fun otherTriggerNamesAndTheLinuxOrder(){
  val xiaomi=PadProfile(PadDevice(0x2717,1,"Pad",axes(MotionEvent.AXIS_Z to -1f,MotionEvent.AXIS_RZ to -1f,MotionEvent.AXIS_BRAKE to 0f,MotionEvent.AXIS_THROTTLE to 0f)))
  assertEquals(listOf(MotionEvent.AXIS_BRAKE),xiaomi.leftTriggers);assertEquals(listOf(MotionEvent.AXIS_THROTTLE),xiaomi.rightTriggers)
  // An Xbox pad on the kernel driver with no key layout of its own.
  val linux=PadProfile(PadDevice(0x045e,0x028e,"Microsoft X-Box 360 pad",axes(*centred)))
  assertEquals(PadLayout.STANDARD,linux.layout);assertEquals(MotionEvent.AXIS_RX,linux.rightX);assertEquals(listOf(MotionEvent.AXIS_Z),linux.leftTriggers);assertEquals(setOf(MotionEvent.AXIS_Z,MotionEvent.AXIS_RZ),linux.restsNegative)
 }
 @Test fun theHatWinsOverDpadKeysAndNeitherWipesTheOther(){
  val p=pad(xbox)
  p.key(KeyEvent.KEYCODE_DPAD_LEFT,0,true);p.read(MotionEvent.AXIS_X to 0.9f);assertArrayEquals(intArrayOf(-1,0),p.dpad)
  p.read(MotionEvent.AXIS_HAT_X to 1f,MotionEvent.AXIS_HAT_Y to 1f);assertArrayEquals(intArrayOf(1,1),p.dpad)
  p.read();p.key(KeyEvent.KEYCODE_DPAD_LEFT,0,false);p.key(KeyEvent.KEYCODE_UNKNOWN,706,true);assertArrayEquals(intArrayOf(0,-1),p.dpad)
  assertEquals(0,p.buttons)
 }
 @Test fun theDeadZoneIsRoundAndBounded(){
  val p=pad(xbox.copy(flat=0.1f))
  p.read(MotionEvent.AXIS_X to 0.07f,MotionEvent.AXIS_Y to 0.07f);assertArrayEquals(floatArrayOf(0f,0f),p.left,0f)
  // Past the circle the small axis keeps its value.
  p.read(MotionEvent.AXIS_X to 0.9f,MotionEvent.AXIS_Y to 0.02f);assertArrayEquals(floatArrayOf(0.9f,0.02f),p.left,0f)
  p.read(MotionEvent.AXIS_X to 1.2f,MotionEvent.AXIS_Y to Float.NaN);assertArrayEquals(floatArrayOf(0f,0f),p.left,0f)
  assertEquals(0.15f,PadProfile(xbox.copy(flat=0.6f)).deadZone,0f);assertEquals(0.05f,PadProfile(xbox).deadZone,0f)
 }
 @Test fun anEventWithNoDeviceReadsTheUsualAxes(){
  val p=pad(PadDevice())
  p.read(MotionEvent.AXIS_Z to 0.5f,MotionEvent.AXIS_LTRIGGER to 0.3f,MotionEvent.AXIS_GAS to 0.9f)
  assertArrayEquals(floatArrayOf(0.5f,0f),p.right,0f);assertArrayEquals(floatArrayOf(0.3f,0.9f),p.triggers,0f)
 }
 @Test fun aControllerButtonIsTakenWhateverItsSource(){
  assertTrue(isPadKey(KeyEvent.KEYCODE_BUTTON_B,false,0x101,0x301))
  assertTrue(isPadKey(KeyEvent.KEYCODE_BUTTON_A,true,0,0))
  assertTrue(isPadKey(KeyEvent.KEYCODE_BACK,false,0x501,0))
  assertTrue(isPadKey(KeyEvent.KEYCODE_DPAD_UP,false,0x101,0x1000511))
  assertFalse("a remote",isPadKey(KeyEvent.KEYCODE_BACK,false,0x101,0x301))
  assertFalse("a fallback copy",isPadKey(KeyEvent.KEYCODE_BACK,true,0x501,0x1000511))
 }
 @Test fun a_digital_gamepad_takes_a_slot_but_a_stickless_remote_does_not(){
  assertTrue(isStreamPadSource(controllerSources(android.view.InputDevice.SOURCE_GAMEPAD,false),faceButtons=true,external=true))
  assertFalse(isStreamPadSource(controllerSources(android.view.InputDevice.SOURCE_JOYSTICK or android.view.InputDevice.SOURCE_DPAD,false),faceButtons=false,external=true))
 }
 @Test fun the_tvs_virtual_search_device_is_no_stream_pad(){
  // virtual-search: built in, keyboard, d-pad and gamepad sources (0x701), no sticks; Generic.kl gives it A and B.
  assertFalse(isStreamPadSource(controllerSources(0x701,sticks=false),faceButtons=true,external=false))
  assertTrue("a pad with sticks",isStreamPadSource(controllerSources(0x1000511,sticks=true),faceButtons=false,external=true))
  assertTrue("a built-in pad with sticks",isStreamPadSource(controllerSources(0x1000511,sticks=true),faceButtons=true,external=false))
 }
 @Test fun aRemoteThatCallsItselfAJoystickIsNoController(){
  // The Xiaomi TV remote: keyboard, d-pad and joystick sources, one generic axis and no sticks.
  val remote=controllerSources(0x1000311,sticks=false)
  assertFalse(isPadKey(KeyEvent.KEYCODE_DPAD_UP,false,0x301,remote));assertFalse(isPadKey(KeyEvent.KEYCODE_BACK,false,0x301,remote))
  assertTrue("a controller with sticks",isPadKey(KeyEvent.KEYCODE_DPAD_UP,false,0x301,controllerSources(0x1000511,sticks=true)))
  assertTrue("a gamepad without sticks",isPadKey(KeyEvent.KEYCODE_DPAD_UP,false,0x301,controllerSources(0x1000411,sticks=false)))
 }
 @Test fun capabilityFlagsFollowTheHardwareAndAndroidVersion(){
  assertTrue(padFlags(31,4,false,false).triggerRumble);assertFalse(padFlags(31,2,false,false).triggerRumble);assertFalse(padFlags(30,4,false,false).triggerRumble)
  assertTrue(padFlags(31,2,true,false).lights);assertTrue(padFlags(34,0,false,true).lights);assertFalse(padFlags(31,2,false,false).lights);assertFalse(padFlags(30,1,true,true).lights)
  assertTrue(padFlags(30,1,false,false).rumble);assertFalse(padFlags(31,0,false,false).rumble)
 }
 @Test fun playerMaskBecomesAPlayerNumber(){assertEquals(0,playerNumberOf(0));assertEquals(1,playerNumberOf(4));assertEquals(2,playerNumberOf(10));assertEquals(4,playerNumberOf(0x1b));assertEquals(5,playerNumberOf(0xff))}
 @Test fun onlyAJoystickWithoutSticksLosesItsMotion(){
  // The remote; the virtual device this TV delivers a controller's sticks from; the controller itself.
  org.junit.Assert.assertTrue(sticklessJoystick(0x1000311,false))
  org.junit.Assert.assertFalse(sticklessJoystick(0x301,false))
  org.junit.Assert.assertFalse(sticklessJoystick(0x1000511,true))
 }

 // Menus: the key a screen sees, from the raw key code and scan code a controller sends.
 private fun menu(d:PadDevice,keyCode:Int,scan:Int)=menuKeyCode(PadProfile(d).bit(keyCode,scan),keyCode)

 /** Generic.kl names the scan codes 304 to 318 in this order; a DualSense with no driver sends its report's order on them (getevent on an Android TV). */
 private val genericKl=intArrayOf(KeyEvent.KEYCODE_BUTTON_A,KeyEvent.KEYCODE_BUTTON_B,KeyEvent.KEYCODE_BUTTON_C,KeyEvent.KEYCODE_BUTTON_X,KeyEvent.KEYCODE_BUTTON_Y,
  KeyEvent.KEYCODE_BUTTON_Z,KeyEvent.KEYCODE_BUTTON_L1,KeyEvent.KEYCODE_BUTTON_R1,KeyEvent.KEYCODE_BUTTON_L2,KeyEvent.KEYCODE_BUTTON_R2,
  KeyEvent.KEYCODE_BUTTON_SELECT,KeyEvent.KEYCODE_BUTTON_START,KeyEvent.KEYCODE_BUTTON_MODE,KeyEvent.KEYCODE_BUTTON_THUMBL,KeyEvent.KEYCODE_BUTTON_THUMBR)

 @Test fun aDualSenseWithNoDriverNavigatesByItsOwnButtons(){
  // Square, Cross, Circle, Triangle, L1, R1, L2, R2, Create, Options, L3, R3, PS, touchpad click.
  val want=intArrayOf(KeyEvent.KEYCODE_BUTTON_X,KeyEvent.KEYCODE_BUTTON_A,KeyEvent.KEYCODE_BUTTON_B,KeyEvent.KEYCODE_BUTTON_Y,KeyEvent.KEYCODE_BUTTON_L1,
   KeyEvent.KEYCODE_BUTTON_R1,KeyEvent.KEYCODE_BUTTON_L2,KeyEvent.KEYCODE_BUTTON_R2,KeyEvent.KEYCODE_BUTTON_SELECT,KeyEvent.KEYCODE_BUTTON_START,
   KeyEvent.KEYCODE_BUTTON_THUMBL,KeyEvent.KEYCODE_BUTTON_THUMBR,KeyEvent.KEYCODE_BUTTON_MODE,KeyEvent.KEYCODE_BUTTON_1)
  for((i,code) in want.withIndex())assertEquals("scan ${304+i}",code,menu(dualsenseReport,genericKl[i],304+i))
  // DualSense Edge: the same report.
  val edge=dualsenseReport.copy(product=0x0df2)
  assertEquals(KeyEvent.KEYCODE_BUTTON_A,menu(edge,KeyEvent.KEYCODE_BUTTON_B,305));assertEquals(KeyEvent.KEYCODE_BUTTON_B,menu(edge,KeyEvent.KEYCODE_BUTTON_C,306))
  // The d-pad and Back are not buttons to rename.
  assertEquals(KeyEvent.KEYCODE_DPAD_UP,menu(dualsenseReport,KeyEvent.KEYCODE_DPAD_UP,0));assertEquals(KeyEvent.KEYCODE_BACK,menu(dualsenseReport,KeyEvent.KEYCODE_BACK,158))
 }
 @Test fun aDualShock4OnTheSonyDriverSwapsNorthAndWestBack(){
  val ds4=PadDevice(0x054c,0x09cc,"Wireless Controller",axes(*centred))
  assertEquals(PadLayout.SONY_DRIVER,PadProfile(ds4).layout)
  assertEquals(KeyEvent.KEYCODE_BUTTON_Y,menu(ds4,KeyEvent.KEYCODE_BUTTON_X,307))   // Triangle
  assertEquals(KeyEvent.KEYCODE_BUTTON_X,menu(ds4,KeyEvent.KEYCODE_BUTTON_Y,308))   // Square
  assertEquals(KeyEvent.KEYCODE_BUTTON_A,menu(ds4,KeyEvent.KEYCODE_BUTTON_A,304));assertEquals(KeyEvent.KEYCODE_BUTTON_B,menu(ds4,KeyEvent.KEYCODE_BUTTON_B,305))
  assertEquals(KeyEvent.KEYCODE_BUTTON_L1,menu(ds4,KeyEvent.KEYCODE_BUTTON_L1,310))
 }
 @Test fun xboxSwitchProAndANamedDualSenseKeepTheirKeys(){
  val pro=PadDevice(0x057e,0x2009,"Pro Controller",axes(MotionEvent.AXIS_Z to -1f,MotionEvent.AXIS_RZ to -1f))
  for(d in listOf(xbox,pro,dualsenseNamed))for(code in KeyEvent.KEYCODE_BUTTON_A..KeyEvent.KEYCODE_BUTTON_MODE){
   val got=menu(d,code,0)
   // BUTTON_C and Z are no button on these pads: they stay as they are too.
   assertEquals("${d.name} $code",code,got)
  }
  assertEquals(KeyEvent.KEYCODE_BACK,menu(xbox,KeyEvent.KEYCODE_BACK,158));assertEquals(KeyEvent.KEYCODE_MENU,menu(xbox,KeyEvent.KEYCODE_MENU,139))
 }
 /** The renamed event keeps its scan code: read again (the stream, the test page) it is the same button, and renaming it again changes nothing. */
 @Test fun aRenamedKeyIsNeverTranslatedTwice(){
  val ds4=PadDevice(0x054c,0x09cc,"Wireless Controller",axes(*centred))
  for(d in listOf(dualsenseReport,dualsenseDriver,ds4,xbox))for((i,raw) in genericKl.withIndex()){
   val p=PadProfile(d);val scan=304+i;val bit=p.bit(raw,scan)
   val once=menuKeyCode(bit,raw)
   assertEquals("${d.name} scan $scan",bit,p.bit(once,scan))
   assertEquals("${d.name} scan $scan",once,menuKeyCode(p.bit(once,scan),once))
  }
 }
}
