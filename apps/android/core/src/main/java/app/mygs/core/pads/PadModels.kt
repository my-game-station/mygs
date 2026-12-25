package app.mygs.core.pads

/** The standard buttons by index (W3C standard gamepad), then the extras some controllers have. */
object PadButton {
 const val SOUTH=0;const val EAST=1;const val LB=4;const val RB=5;const val LT=6;const val RT=7
 const val SELECT=8;const val START=9;const val LS=10;const val RS=11;const val UP=12;const val DOWN=13;const val LEFT=14;const val RIGHT=15;const val HOME=16
 const val TOUCH=17;const val MUTE=18;const val FN_LEFT=19;const val FN_RIGHT=20;const val BACK_LEFT=21;const val BACK_RIGHT=22
}
const val STANDARD_BUTTONS=17
const val ALL_BUTTONS=23

val FAMILY_NAMES=mapOf("xbox_series" to "Xbox Series","xbox_one" to "Xbox One","xbox_360" to "Xbox 360","dualsense" to "DualSense",
 "dualsense_edge" to "DualSense Edge","dualshock4" to "DualShock 4","switch_pro" to "Switch Pro","steam" to "Steam",
 "saitake_7011" to "Saitake STK-7011","generic" to "Controller")

/** The family of a controller from its USB ids and name, as the host decides it (host_daemon/controllers.rs). */
fun padFamily(vendor:Int,product:Int,name:String):String {
 val lower=name.lowercase()
 return when {
  vendor==0x054c&&product==0x0df2->"dualsense_edge"
  vendor==0x054c&&product==0x0ce6->"dualsense"
  vendor==0x054c&&product in setOf(0x05c4,0x09cc,0x0ba0)->"dualshock4"
  vendor==0x057e&&product==0x2009->"switch_pro"
  vendor==0x28de->"steam"
  vendor==0x045e&&product in setOf(0x028e,0x028f,0x0291,0x02a1,0x0719)->"xbox_360"
  vendor==0x045e&&product in setOf(0x02d1,0x02dd,0x02e0,0x02e3,0x02ea,0x02fd,0x0b00,0x0b05)->"xbox_one"
  vendor==0x045e->"xbox_series"
  "gc-pad" in lower->"saitake_7011"
  "360" in lower->"xbox_360"
  "xbox" in lower||"x-box" in lower->"xbox_series"
  else->"generic"
 }
}

class PadFeatures(val touchpad:Boolean,val mute:Boolean,val light:Boolean,val players:Boolean,val adaptive:Boolean,val gyro:Boolean,val edge:Boolean)

/** What one family has beyond the standard buttons and axes. */
fun padFeatures(family:String):PadFeatures {
 val ps5=family=="dualsense"||family=="dualsense_edge"
 val sony=ps5||family=="dualshock4"
 return PadFeatures(sony,ps5,sony,ps5||family=="switch_pro",ps5,sony||family=="switch_pro"||family=="steam",family=="dualsense_edge")
}

/** The buttons the test checklist covers: the standard ones, and this family's extras when they can be read. */
fun testButtons(family:String,extras:Boolean=true):List<Int> {
 val f=padFeatures(family)
 return (0 until STANDARD_BUTTONS).toList()+if(!extras)emptyList() else
  (if(f.touchpad)listOf(PadButton.TOUCH) else emptyList())+(if(f.mute)listOf(PadButton.MUTE) else emptyList())+
  (if(f.edge)listOf(PadButton.FN_LEFT,PadButton.FN_RIGHT,PadButton.BACK_LEFT,PadButton.BACK_RIGHT) else emptyList())
}

enum class PadLayout { XBOX, PLAYSTATION, NINTENDO, GENERIC }
fun layoutOf(family:String)=when {
 family.startsWith("xbox")||family=="steam"||family=="saitake_7011"->PadLayout.XBOX
 family=="switch_pro"->PadLayout.NINTENDO
 family=="generic"->PadLayout.GENERIC
 else->PadLayout.PLAYSTATION
}

/** The button held to finish a controller test, the East button, by its name on this family: Circle, B, A on a Switch Pro. */
fun finishKey(family:String)=if(layoutOf(family)==PadLayout.PLAYSTATION)"Circle" else shortNames(family)[PadButton.EAST]

/** What each button is called on this family's controller, short: symbols and arrows. */
fun shortNames(family:String):List<String> {
 val layout=layoutOf(family)
 val face=when(layout){PadLayout.XBOX->listOf("A","B","X","Y");PadLayout.PLAYSTATION->listOf("✕","○","□","△");PadLayout.NINTENDO->listOf("B","A","Y","X");PadLayout.GENERIC->listOf("1","2","3","4")}
 val shoulders=when(layout){PadLayout.XBOX->listOf("LB","RB","LT","RT");PadLayout.NINTENDO->listOf("L","R","ZL","ZR");else->listOf("L1","R1","L2","R2")}
 val menu=when(layout){
  PadLayout.XBOX->when(family){"xbox_360"->listOf("Back","Start");"saitake_7011"->listOf("Select","Start");else->listOf("View","Menu")}
  PadLayout.PLAYSTATION->listOf(if(family=="dualshock4")"Share" else "Create","Options")
  PadLayout.NINTENDO->listOf("Minus","Plus")
  PadLayout.GENERIC->listOf("Select","Start")
 }
 val sticks=if(layout==PadLayout.PLAYSTATION)listOf("L3","R3") else listOf("LS","RS")
 val home=when(layout){
  PadLayout.XBOX->when(family){"steam"->"Steam";"xbox_360"->"Guide";"saitake_7011"->"Home";else->"Xbox"}
  PadLayout.PLAYSTATION->"PS"
  else->"Home"
 }
 return face+shoulders+menu+sticks+listOf("↑","↓","←","→",home,"Touch","Mute","Fn L","Fn R","Back L","Back R")
}
