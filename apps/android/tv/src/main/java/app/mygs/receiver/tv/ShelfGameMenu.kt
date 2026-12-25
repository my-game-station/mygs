package app.mygs.receiver.tv

import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import app.mygs.receiver.BuildConfig

internal val LocalShelfGameMenu=staticCompositionLocalOf<ShelfGameMenu?>{null}

/** Home's game sheets share the existing artwork and leave both Shelf lists in place. */
internal class ShelfGameMenu(
 private val frost:HomeFrost,
 private val moves:()->Int,
 private val zone:()->ShelfZone,
 private val settled:()->Boolean,
){
 val scroll=ShelfMenuScroll()
 private val artwork=if(BuildConfig.DEBUG)mutableMapOf<Artwork,LayoutCoordinates>() else null
 enum class Artwork{ROW_COVER,DETAILS_COVER,LOGO}

 fun Modifier.track(part:Artwork):Modifier=if(artwork!=null)onGloballyPositioned{artwork[part]=it} else this

 fun show(progress:()->Float):OpenSheet{
  scroll.open()
  val clear=frost.show(GAME_FROST_ANCHOR,progress)
  // The real nodes, in window coordinates including transforms and the list's scroll offset.
  // Skip an unfinished Shelf morph and any artwork already scrolled out of view.
  val cover=if(zone()==ShelfZone.COVER)Artwork.ROW_COVER else Artwork.DETAILS_COVER
  val before=artwork?.takeIf{settled()}?.mapNotNull{(part,c)->
   if((part==cover||part==Artwork.LOGO)&&c.isAttached&&!c.boundsInWindow().isEmpty)
    Triple(part,c,c.boundsInWindow(clipBounds=false))
   else null
  }.orEmpty()
  return OpenSheet(
   verify={step->
    for((part,c,expected) in before){
     val actual=c.takeIf{it.isAttached}?.boundsInWindow(clipBounds=false)
     if(actual!=expected)android.util.Log.e("MygsShelf","Game menu $step moved $part from $expected to $actual")
    }
   },
   close={clear();scroll.close(moves())},
  )
 }

 class OpenSheet(val verify:(String)->Unit,val close:()->Unit)
}
