package app.mygs.receiver.tv

import android.os.Bundle
import android.os.SystemClock
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import app.mygs.core.group.NearbyRow
import app.mygs.core.settings.ClientSettings
import app.mygs.ui.LocalControls
import app.mygs.ui.Sounds
import app.mygs.ui.group.approverTitle
import app.mygs.ui.group.nearbyItems
import app.mygs.ui.group.pickLine
import java.io.File
import app.mygs.ui.LanguageRoot

/**
 * Debug builds only: the TV's pairing cards drawn by the real composables with fixed data, so they can be seen without
 * pairing. `--es state` asking, name-group, approving, invited, add, leave, remove, refused or removed. Nothing is sent.
 * The Launcher's screensaver too, at a stage it reaches only after minutes: saver, saver-dim, saver-black or saver-off
 * (the last seconds before it turns the TV off, which it does not do here).
 */
class PairingLookActivity:ComponentActivity(){
 override fun onCreate(savedInstanceState:Bundle?){
  super.onCreate(savedInstanceState)
  val state=intent.getStringExtra("state")?:"approving"
  val settings=ClientSettings(this)
  val ui=TvUi(Sounds(this).apply{enabled=false},settings){runOnUiThread(it)}
  val nav=TvNav()
  SAVER[state]?.let{ran->
   return setContent{LanguageRoot(settings.language){DreamScreen(settings.launcher,File(cacheDir,"art"),3_600_000L.takeIf{state=="saver-off"}?:0L,SystemClock.uptimeMillis()-ran){}}}
  }
  setContent{LanguageRoot(settings.language){
   CompositionLocalProvider(LocalTvUi provides ui,LocalNav provides nav,LocalControls provides tvControls(ui,nav)){
    Box(Modifier.fillMaxSize().background(Tv.Background)){Look(state)}
   }
  }}
 }
 private companion object{
  /** How long the screensaver has run. */
  val SAVER=mapOf("saver" to 0L,"saver-dim" to DIM_AFTER_MS,"saver-black" to BLACK_AFTER_MS,"saver-off" to 3_600_000L-COUNTDOWN_MS)
 }
}

@androidx.compose.runtime.Composable
private fun Look(state:String){
 val start=TAB_START
 when(state){
  "asking"->AskingCard(pickLine(42,"Maple"),42,110,start){}
  "name-group"->NameGroupCard(approverTitle("Pocket phone",null),"Home","r",start,{}){}
  "approving"->RequestDialog(approverTitle("Pocket phone","Home"),null,listOf(17,42,88),"r",start,100,{})
  "invited"->RequestDialog("Join the Home group?","From Cedar",listOf(17,42,88),"r",start,100,{})
  "add"->AddDeviceCard(nearbyItems(listOf(NearbyRow("a","Maple",group=false,kind="computer"),NearbyRow("b","Willow",group=false,kind="computer")),member=true),start,{}){}
  "leave"->ConfirmCard("Leave the Home group?",null,"Leave",danger=true,start,{}){}
  "remove"->ConfirmCard("Remove Maple from the Home group?",null,"Remove",danger=true,start,{}){}
  "refused"->NoticeCard("Busy, try later","Close",start){}
  "removed"->NoticeCard("Removed from the group","OK",start){}
 }
}
