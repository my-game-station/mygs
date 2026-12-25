package app.mygs.phone.devices

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import app.mygs.phone.Phone
import app.mygs.ui.MygsColors
import app.mygs.ui.BasicText
import app.mygs.ui.group.ChoicesDialog
import app.mygs.ui.group.DigitsCard
import app.mygs.ui.group.GroupNameField
import app.mygs.ui.group.approverTitle
import app.mygs.ui.group.choiceCircle
import app.mygs.ui.group.countdown
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File
import java.time.Duration
import app.mygs.phone.R

/**
 * Test hook (compiled only with -PmygsTestHooks=true): the phone's pairing dialogs drawn to PNGs for
 * review, at a wide and a narrow phone, no device.
 * `./gradlew :phone:testDebugUnitTest -PmygsTestHooks=true -PjoinShots=<dir> --tests '*JoinPanelShots*'`.
 * shortcut: the dialog's card and buttons are drawn here in MygsDialog's and DialogButton's look (they need a whole
 * PhoneApp and a dialog window), so the buttons' focus look is not shown; render the real dialogs if those change.
 */
@RunWith(org.robolectric.RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk=[35],application=Application::class)
class JoinPanelShots {
 private val dir=File(System.getProperty("joinShots")?:"build/join-shots")

 @Composable
 private fun Card(content:@Composable ()->Unit)=Box(Modifier.fillMaxSize().background(MygsColors.Background),contentAlignment=Alignment.Center){
  Column(Modifier.widthIn(max=480.dp).fillMaxWidth().clip(RoundedCornerShape(Phone.CardRadius)).background(MygsColors.Surface).padding(24.dp),
   horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(16.dp)){content()}
 }

 @Composable
 private fun Button(label:String,primary:Boolean=false)=Box(Modifier.width(DIALOG_BUTTON).height(Phone.RowHeight).clip(RoundedCornerShape(Phone.ControlRadius))
  .background(if(primary)MygsColors.Accent else MygsColors.Raised),contentAlignment=Alignment.Center){
  BasicText(label,style=Phone.Row.copy(color=if(primary)MygsColors.OnAccent else MygsColors.Foreground,fontWeight=FontWeight.SemiBold))
 }

 private fun shot(file:String,qualifiers:String,content:@Composable ()->Unit){
  RuntimeEnvironment.setQualifiers(qualifiers)
  val controller=Robolectric.buildActivity(ComponentActivity::class.java)
  controller.get().setTheme(R.style.Phone)
  val activity=controller.setup().get()
  activity.setContent{Card(content)}
  shadowOf(Looper.getMainLooper()).idleFor(Duration.ofSeconds(1))
  val view=activity.window.decorView
  val bitmap=Bitmap.createBitmap(view.width,view.height,Bitmap.Config.ARGB_8888)
  view.draw(Canvas(bitmap))
  dir.mkdirs()
  File(dir,file).outputStream().use{bitmap.compress(Bitmap.CompressFormat.PNG,100,it)}
  // A live activity keeps its composition running into the next shot's.
  controller.pause().stop().destroy()
 }

 @Composable
 private fun Approve(){
  ChoicesDialog(approverTitle("Pixel 9","Home"),null,listOf(17,42,88),{},{label,_->Button(label)},Modifier.fillMaxWidth(),gap=16.dp,
   titleStyle=Phone.ScreenTitle,size=choiceCircle(dialogInside(LocalConfiguration.current.screenWidthDp.dp))){
   BasicText(countdown(100),style=Phone.Caption.copy(textAlign=TextAlign.Center))
  }
 }

 // One test: Compose's main dispatcher outlives Robolectric's per-test looper, so a later test's effects never run.
 @Test fun shots(){
  val wide="w851dp-h393dp-xxhdpi"
  val narrow="w320dp-h640dp-xhdpi"
  shot("phone-asking.png",wide){DigitsCard(42,"studybook",110);Button("Cancel")}
  shot("phone-approve.png",wide){Approve()}
  shot("phone-approve-narrow.png",narrow){Approve()}
  shot("phone-name-group.png",wide){
   BasicText("Name the group",style=Phone.ScreenTitle.copy(textAlign=TextAlign.Center))
   GroupNameField("Home",{},Modifier.fillMaxWidth())
   Button("Continue",primary=true)
  }
 }
}
