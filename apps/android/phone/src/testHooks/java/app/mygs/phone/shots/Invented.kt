package app.mygs.phone.shots

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import java.io.File

/**
 * The invented games of the README pictures: a folder or link `games` in the output folder with `games.tsv` (id, title,
 * kind of game, more, and last its description) and, for each id, `out/<id>-cover.png`, `-back.png` and `-logo.png`.
 */
object Invented {
 class One(val title:String,val kind:String,val about:String,private val files:String){
  /** The picture in the size the app asks for: a logo whole and [margin] from the edges, the others filling it. */
  fun art(which:String,w:Int,h:Int,margin:Int=0):Bitmap{
   val logo=which=="logo"
   val from=checkNotNull(BitmapFactory.decodeFile("$files-$which.png")){"$files-$which.png"}
   val to=Bitmap.createBitmap(w,h,Bitmap.Config.ARGB_8888)
   val part=if(logo)seen(from) else Rect(0,0,from.width,from.height)
   val (x,y)=(w-2*margin)/part.width().toFloat() to (h-2*margin)/part.height().toFloat()
   val by=if(logo)minOf(x,y) else maxOf(x,y)
   val (a,b)=part.width()*by/2 to part.height()*by/2
   Canvas(to).drawBitmap(from,part,RectF(w/2f-a,h/2f-b,w/2f+a,h/2f+b),Paint(Paint.FILTER_BITMAP_FLAG))
   from.recycle();return to
  }
  /** Without the empty space around it, as a host trims a logo. */
  private fun seen(b:Bitmap):Rect{
   val r=Rect(b.width,b.height,0,0);val row=IntArray(b.width)
   for(y in 0 until b.height){b.getPixels(row,0,b.width,0,y,b.width,1);for(x in row.indices)if(row[x] ushr 24>8)r.union(x,y,x+1,y+1)}
   return r
  }
 }
 private val dir=File(System.getProperty("joinShots")?:".","games")
 val all=File(dir,"games.tsv").takeIf{it.exists()}?.readLines().orEmpty().map{it.split('\t')}.map{One(it[1],it[2],it.last(),"$dir/out/${it[0]}")}
 /** Read on the test's own thread: the native decoder dies when its first use is on a thread beside it. */
 init{all.firstOrNull()?.art("cover",2,3)?.recycle()}
 fun named(title:String)=all.firstOrNull{it.title==title}
}
