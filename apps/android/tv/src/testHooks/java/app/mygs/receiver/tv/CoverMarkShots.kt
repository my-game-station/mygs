package app.mygs.receiver.tv

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Handler
import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.unit.dp
import app.mygs.core.hosts.PairedHost
import app.mygs.core.library.Game
import app.mygs.core.library.HostStatus
import app.mygs.core.library.HostView
import app.mygs.core.library.LibraryModel
import app.mygs.core.library.Title
import app.mygs.receiver.FeatureResponse
import app.mygs.ui.ArtCache
import app.mygs.ui.CoverFace
import app.mygs.ui.CoverSizes
import org.json.JSONObject
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File
import java.time.Duration

/** Test hook, as [JoinPanelShots]: the TV's covers with one store's mark and with several, on a light and a dark picture. */
@RunWith(org.robolectric.RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk=[35],application=Application::class,qualifiers="w960dp-h540dp-xhdpi")
class CoverMarkShots {
 private fun game(host:String,n:Int,source:String)=Game(host,n.toString().padStart(64,'0'),"Game","game",true,true,false,source,false)

 @Test fun covers(){
  val controller=Robolectric.buildActivity(ComponentActivity::class.java)
  controller.get().setTheme(android.R.style.Theme_Material_NoActionBar_Fullscreen)
  val activity=controller.setup().get()
  val post:(()->Unit)->Unit={Handler(Looper.getMainLooper()).post(it)}
  val hosts=(0..2).map{HostView(PairedHost("h$it","Host $it","192.0.2.$it:9",ByteArray(0),quiet=true),HostStatus.ONLINE,libraryKnown=true)}
  // The "picture" is its colour: the light row's games have even numbers.
  val model=LibraryModel({hosts.map{it.host}},{it()},post,call={_,request->
   val r=JSONObject(request);val body=r.getString("path").removePrefix("/mygs/v1/art/").substringBefore('/').trimStart('0').ifEmpty{"0"}.toByteArray()
   FeatureResponse.decode((JSONObject().put("request_id",r.getLong("request_id")).put("status",200).put("length",body.size).put("content_type","image/png").put("etag",JSONObject.NULL).toString()+"\n").toByteArray()+body,r.getLong("request_id"))
  })
  model.preview(hosts)
  val cache=ArtCache(activity,model)
  val paint:(File,Int)->ImageBitmap?={file,_->Bitmap.createBitmap(300,450,Bitmap.Config.ARGB_8888).apply{eraseColor(if(file.readText().toInt()%2==0)0xFFF6F6F4.toInt() else 0xFF7A2E4E.toInt())}.asImageBitmap()}
  ArtCache::class.java.getDeclaredField("decoder").apply{isAccessible=true}.set(cache,paint)
  val kinds=listOf(listOf("steam"),listOf("epicgames"),listOf("local"),listOf("steam","steam"),listOf("steam","gog"),listOf("steam","epicgames","gog"))
  activity.setContent{
   Column(Modifier.fillMaxSize().background(Tv.Background).padding(32.dp),verticalArrangement=Arrangement.spacedBy(24.dp)){
    for(row in 0..1)Row(horizontalArrangement=Arrangement.spacedBy(20.dp)){
     kinds.forEachIndexed{i,stores->
      val copies=stores.mapIndexed{c,s->game("h$c",100*(c+1)+2*i+row,s)}
      CoverFace(cache,Title("t$row$i","Game",copies),copies.first(),null,false,264,post,CoverSizes.TV,Modifier.size(132.dp,198.dp).clip(RoundedCornerShape(12.dp)))
     }
    }
   }
  }
  repeat(12){Thread.sleep(60);shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(200))}
  val view=activity.window.decorView
  val bitmap=Bitmap.createBitmap(view.width,view.height,Bitmap.Config.ARGB_8888);view.draw(Canvas(bitmap))
  File(System.getProperty("joinShots")?:"build/join-shots").apply{mkdirs()}.resolve("tv-cover-marks.png").outputStream().use{bitmap.compress(Bitmap.CompressFormat.PNG,100,it)}
  controller.pause().stop().destroy()
 }
}
