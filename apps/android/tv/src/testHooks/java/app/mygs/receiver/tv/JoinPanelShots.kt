package app.mygs.receiver.tv

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.mygs.core.settings.ClientSettings
import app.mygs.ui.Sounds
import app.mygs.ui.group.approverTitle
import app.mygs.ui.group.pickLine
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File
import java.time.Duration
import app.mygs.ui.LocalControls

/**
 * Test hook (compiled only with -PmygsTestHooks=true): the TV's pairing cards drawn to PNGs for review,
 * no device. `./gradlew :tv:testTvDebugUnitTest -PmygsTestHooks=true -PjoinShots=<dir> --tests '*JoinPanelShots*'`.
 */
@RunWith(org.robolectric.RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk=[35],application=Application::class,qualifiers="w960dp-h540dp-xhdpi")
class JoinPanelShots {
 private val dir=File(System.getProperty("joinShots")?:"build/join-shots")

 private fun shot(file:String,card:@Composable ()->Unit){
  val controller=Robolectric.buildActivity(ComponentActivity::class.java)
  controller.get().setTheme(android.R.style.Theme_Material_NoActionBar_Fullscreen)
  val activity=controller.setup().get()
  // A TV has no touch mode: in it Compose leaves clickable items unfocusable.
  activity.window.decorView.requestFocusFromTouch()
  val ui=TvUi(Sounds(activity),ClientSettings(activity.getSharedPreferences("shots",0),tv=true)){it()}
  activity.setContent{
   val nav=androidx.compose.runtime.remember{TvNav()}
   CompositionLocalProvider(LocalTvUi provides ui,LocalNav provides nav,LocalControls provides tvControls(ui,nav)){
    Box(Modifier.fillMaxSize().background(Tv.Background)){card()}
   }
  }
  controller.windowFocusChanged(true)
  shadowOf(Looper.getMainLooper()).idleFor(Duration.ofSeconds(2))
  val view=activity.window.decorView
  val bitmap=Bitmap.createBitmap(view.width,view.height,Bitmap.Config.ARGB_8888)
  view.draw(Canvas(bitmap))
  dir.mkdirs()
  File(dir,file).outputStream().use{bitmap.compress(Bitmap.CompressFormat.PNG,100,it)}
  // A live activity keeps its composition running into the next shot's.
  controller.pause().stop().destroy()
 }

 // One test: Compose's main dispatcher outlives Robolectric's per-test looper, so a later test's effects never run.
 @Test fun shots(){
  shot("tv-asking.png"){AskingCard(pickLine(42,"studybook"),42,110,0.dp){}}
  shot("tv-approve.png"){RequestDialog(approverTitle("Pixel 9","Home"),null,listOf(17,42,88),"r1",0.dp,100){}}
  shot("tv-name-group.png"){NameGroupCard(approverTitle("Pixel 9",null),"Home","r3",0.dp,{}){}}
  shot("tv-leave.png"){ConfirmCard("Leave the Home group?",null,"Leave",danger=true,0.dp,{}){}}
 }
}
