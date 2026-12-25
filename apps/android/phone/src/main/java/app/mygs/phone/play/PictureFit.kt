package app.mygs.phone.play

data class Size(val width:Int,val height:Int)

/**
 * The picture's size in a [viewW] x [viewH] view for Settings' picture fit (from the owner's MygsPictureLayout):
 * `fit` shows all of it with bars, `fill` covers the view and crops, `stretch` takes the view's shape. Null when
 * either size is unknown. Fit rounds inward and Fill outward, so the bounded side is exact.
 */
fun fit(viewW:Int,viewH:Int,videoW:Int,videoH:Int,mode:String):Size? {
 if(viewW<=0||viewH<=0||videoW<=0||videoH<=0)return null
 if(mode=="stretch")return Size(viewW,viewH)
 val horizontal=viewW.toLong()*videoH
 val vertical=viewH.toLong()*videoW
 val fill=mode=="fill"
 val widthBound=if(fill)horizontal>=vertical else horizontal<=vertical
 fun scaled(n:Long,d:Int)=(n+if(fill)d-1L else 0L)/d
 val w=if(widthBound)viewW.toLong() else scaled(vertical,videoH)
 val h=if(widthBound)scaled(horizontal,videoW) else viewH.toLong()
 if(w>Int.MAX_VALUE||h>Int.MAX_VALUE)return null
 return Size(w.toInt().coerceAtLeast(1),h.toInt().coerceAtLeast(1))
}

/** A screen joined beside a lead always fits the lead's picture with bars, whatever Settings say ([mode]). */
fun pictureFitFor(mode:String,joined:Boolean)=if(joined)"fit" else mode

/** Pinch zoom of the picture: [scale] times its fitted size, its centre moved [x], [y] px from the view's centre. */
data class Zoom(val scale:Float=1f,val x:Float=0f,val y:Float=0f){
 /**
  * After a pinch by [factor] about ([fx], [fy]) in view px and a pan by [dx], [dy]: the point under the fingers stays
  * under them, the scale stays 1 to [MAX_ZOOM], and a zoomed picture never pulls its edge inside the view.
  */
 fun pinched(factor:Float,fx:Float,fy:Float,dx:Float,dy:Float,pic:Size,viewW:Int,viewH:Int):Zoom {
  if(!factor.isFinite()||factor<=0f)return this
  val s=(scale*factor).coerceIn(1f,MAX_ZOOM);val k=s/scale
  val ox=fx-viewW/2f;val oy=fy-viewH/2f
  fun clamp(v:Float,picSide:Int,view:Int):Float{val room=(picSide*s-view)/2f;return if(room<=0f)0f else v.coerceIn(-room,room)}
  return Zoom(s,clamp(ox-(ox-x)*k+dx,pic.width,viewW),clamp(oy-(oy-y)*k+dy,pic.height,viewH))
 }
 companion object { const val MAX_ZOOM=4f }
}

/** A touch at ([tx], [ty]) in view px as the 0..1 place on the [pic] shown zoomed by [zoom]; a touch on a bar points at the nearest edge. */
fun pointAt(tx:Float,ty:Float,viewW:Int,viewH:Int,pic:Size,zoom:Zoom):FloatArray? {
 val w=pic.width*zoom.scale;val h=pic.height*zoom.scale
 if(w<=0f||h<=0f)return null
 val u=(tx-(viewW/2f+zoom.x-w/2f))/w;val v=(ty-(viewH/2f+zoom.y-h/2f))/h
 return floatArrayOf(u.coerceIn(0f,1f),v.coerceIn(0f,1f))
}
