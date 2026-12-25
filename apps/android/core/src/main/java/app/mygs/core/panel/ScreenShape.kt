package app.mygs.core.panel

import app.mygs.core.stream.parseResolution

/**
 * The size [size] becomes on a [screen] during play: the host keeps only its height,
 * never above the screen's, and the screen keeps its shape, with even sides. Mirrors the host's `shaped`.
 * A size that comes out as the screen is "current"; anything not a size is returned as it is.
 */
fun shapedForScreen(size:String,screen:Pair<Int,Int>?):String {
 val (sw,sh)=screen?:return size
 val wanted=parseResolution(size)?.second?:return size
 val h=minOf(wanted,sh)/2*2
 // Rounded to the nearest even width, as the host does.
 val w=minOf(((h.toLong()*sw+sh)/(2L*sh)*2).toInt(),sw/2*2)
 return if(w==sw/2*2&&h==sh/2*2)"current" else "${w}x$h"
}
