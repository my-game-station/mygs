package app.mygs.phone.shots

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Path
import android.graphics.RectF
import android.graphics.drawable.AdaptiveIconDrawable
import androidx.activity.ComponentActivity
import app.mygs.phone.R
import app.mygs.ui.R as MygsR
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File

/** Test hook, as [ScreenShots]: the phone's start screen before and since Android 12, and its icon in the masks launchers use. */
@RunWith(org.robolectric.RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk=[35],application=Application::class,qualifiers="w390dp-h844dp-port-xhdpi")
class LogoShots {
 private fun save(name:String,w:Int,h:Int,draw:(Canvas)->Unit){
  val b=Bitmap.createBitmap(w,h,Bitmap.Config.ARGB_8888);draw(Canvas(b))
  File(System.getProperty("joinShots")?:"build/screen-shots","logo").apply{mkdirs()}.resolve("$name.png").outputStream().use{b.compress(Bitmap.CompressFormat.PNG,100,it)}
 }
 @Test fun draw(){
  val activity=Robolectric.buildActivity(ComponentActivity::class.java).get();val d=activity.resources.displayMetrics.density
  val w=(390*d).toInt();val h=(844*d).toInt()
  save("phone-start",w,h){c->activity.getDrawable(R.drawable.phone_start)!!.apply{setBounds(0,0,w,h)}.draw(c)}
  save("phone-start-android12",w,h){c->
   c.drawColor(activity.getColor(MygsR.color.start_ground))
   val x=(100*d).toInt();val y=(80*d).toInt();val under=(60*d).toInt()
   activity.getDrawable(R.drawable.phone_start_name)!!.apply{setBounds(w/2-x,h-under-y,w/2+x,h-under)}.draw(c)
   val side=(144*d).toInt()
   c.clipPath(Path().apply{addCircle(w/2f,h/2f,96*d,Path.Direction.CW)})
   activity.getDrawable(R.drawable.phone_start_box)!!.apply{setBounds(w/2-side,h/2-side,w/2+side,h/2+side)}.draw(c)
  }
  val icon=activity.getDrawable(MygsR.mipmap.app_icon) as AdaptiveIconDrawable
  for((ground,colour) in listOf("dark" to 0xFF101418.toInt(),"light" to 0xFFF2F4F8.toInt()))save("phone-icon-$ground",1120,560){c->
   c.drawColor(colour)
   for((i,round) in listOf(true,false).withIndex()){
    val box=RectF(0f,0f,400f,400f).apply{offset(100f+520*i,80f)}
    val mask=Path().apply{if(round)addOval(box,Path.Direction.CW) else addRoundRect(box,120f,120f,Path.Direction.CW)}
    c.save();c.clipPath(mask)
    // The layers are half as large again as what is seen of them.
    for(layer in listOf(icon.background,icon.foreground)){layer.setBounds((box.left-100).toInt(),(box.top-100).toInt(),(box.right+100).toInt(),(box.bottom+100).toInt());layer.draw(c)}
    c.restore()
   }
  }
 }
}
