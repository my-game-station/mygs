package app.mygs.receiver.tv

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.coerceAtLeast
import androidx.compose.ui.unit.coerceIn
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.min
import kotlin.math.abs
import kotlinx.coroutines.flow.first
import kotlin.math.roundToInt
import app.mygs.receiver.BuildConfig

/** Shelf covers: smaller than the grid's so the selected game's buttons show under the row; decoded at the grid's size (106 dp). */
internal val SHELF_COVER=86.dp
/** The info, the buttons and the details start on the shared content start ([Tv.ContentStart], inside the safe margin). */
internal val SHELF_INFO_START=Tv.ContentStart-Tv.SafeX
/** How far a focused cover grows past each side as it lifts ([FocusLook.COVER]). */
internal val SHELF_LIFT=SHELF_COVER*((FocusLook.COVER.scale-1f)/2f)
/**
 * The covers' start inset at rest: the focused cover, grown, lands with its edge on the content start, the same for the
 * first game and a later one in the slot.
 */
internal val SHELF_START=if(BuildConfig.LAUNCHER)SHELF_INFO_START+SHELF_LIFT else 24.dp
/**
 * Below the lifted cover before the info at rest: air, so the cover flies clear of the logo and its shadow fades over it
 * (round 5 on the TV: 12 dp read cramped). MyGS Launcher only ([SHELF_REST_FLOOR]).
 */
internal val SHELF_SHADOW=32.dp
/**
 * The Shelf info's logo slot, the space under the logo and the gaps around the buttons. MyGS Launcher gives the 20 dp the
 * wider [SHELF_SHADOW] took back here, so the buttons and the facts line keep their place on a 1080p screen.
 */
internal val SHELF_LOGO=if(BuildConfig.LAUNCHER)100.dp else 108.dp
internal val SHELF_LOGO_GAP=if(BuildConfig.LAUNCHER)6.dp else 10.dp
internal val SHELF_HEAD_GAP=if(BuildConfig.LAUNCHER)12.dp else 16.dp
/**
 * Above the row of covers, under the tab bar. MyGS Launcher: the covers close under the bar, at one place on the screen (the bar
 * and Home's top are fixed); the lifted cover's halo is not clipped there but rises over the bar. MyGS TV keeps its ringed cover's 24 dp.
 */
internal val SHELF_TOP=24.dp
/**
 * MyGS Launcher: the room the row of covers takes past its place above and below, so a lifted cover's halo and shadow
 * fit inside the row's own clip (a scrolling row clips just past its bounds) now that [SHELF_TOP] is small.
 */
internal val SHELF_ROW_ROOM=if(BuildConfig.LAUNCHER)40.dp else 0.dp
/** Above the game view (its cover, logo and buttons), under the tab bar. */
internal val SHELF_PAGE_TOP=if(BuildConfig.LAUNCHER)32.dp else 24.dp
/**
 * The least [shelfRestDown] (from the info's place, [SHELF_PAGE_TOP] down): under the row of covers, lifted with its
 * shadow (MyGS TV: grown 1.5x and ringed).
 */
internal val SHELF_REST_FLOOR=if(BuildConfig.LAUNCHER)SHELF_TOP-SHELF_PAGE_TOP+SHELF_COVER*1.5f*(1f+(FocusLook.COVER.scale-1f)/2f)+SHELF_SHADOW else SHELF_TOP+SHELF_COVER*1.5f+18.dp
internal val SHELF_GAP=24.dp
/** The details' room below their last item. */
internal val SHELF_BOTTOM=24.dp
/**
 * The facts footer's bottom edge above the screen's at rest: the info line, buttons and tags stand on it, each on one
 * line for every game, and the logo grows up from the tags. MyGS Launcher: lower than MyGS TV's start inset.
 */
internal val SHELF_REST_BOTTOM=if(BuildConfig.LAUNCHER)16.dp else SHELF_BOTTOM
/** Between the details' cover and the logo, as on the game page. */
internal val SHELF_COVER_GAP=36.dp
/** Between the tags and the buttons, and the buttons and the facts. */
internal val SHELF_INFO_GAP=16.dp

/** The transition's windows: the row leaves, the cover travels and the info slides, then the details come in. */
private const val ROW_END=0.5f
private const val TRAVEL_END=0.7f
private const val INFO_START=0.1f
private const val DETAILS_START=0.5f

/** How long focus rests on a cover, after its game's info has followed it, before its details are composed ahead. */
const val DETAILS_AHEAD_MS=350L
/** Far below the screen: the details at rest. */
private const val DETAILS_AWAY=100_000f
/** The details lie under the head while open or moving ([expanded]), or composed ahead at rest ([ready]). */
fun detailsLaidOut(expanded:Boolean,ready:Boolean)=expanded||ready
/**
 * Of the [total] items under the Shelf's head (the details, then each page section), how many are laid out now: all
 * once [expanded], else the [staged] ones composed ahead at rest, one more a frame ([ShelfMorph.staged]).
 */
fun shelfStaged(expanded:Boolean,staged:Int,total:Int)=if(expanded)total else staged.coerceIn(0,total)

/** [p]'s part between [from] and [to] of the one transition (0 before, 1 after), eased: running p back plays every part in reverse. */
fun shelfStage(p:Float,from:Float,to:Float):Float=Motion.Easing.transform(((p-from)/(to-from)).coerceIn(0f,1f))

/** The details' cover width: the game page's, less on a short screen so the details below it keep a third of the screen. */
fun shelfCoverWidth(area:Dp):Dp=((area*2f/3f-SHELF_PAGE_TOP)/1.5f).coerceIn(SHELF_COVER,GAME_COVER)

/**
 * How far the info sits below its laid out place (SHELF_PAGE_TOP under the page's top) at rest: the facts footer's bottom
 * ([factsEnd], always reserved right under the buttons) SHELF_REST_BOTTOM above [area]'s edge, so the tags, the buttons
 * and the footer stay put whatever the logo's height; lifted only so a note under them ([columnEnd], the info's height;
 * MyGS TV, MyGS Launcher shows notes beside the buttons) still shows, and never up over the row of covers, lifted with its
 * shadow (wrapped buttons at the info's narrower details width would push it there).
 */
fun shelfRestDown(area:Dp,factsEnd:Dp,columnEnd:Dp):Dp=
 min(area-SHELF_REST_BOTTOM-SHELF_PAGE_TOP-factsEnd,area-SHELF_PAGE_TOP-columnEnd-8.dp).coerceAtLeast(SHELF_REST_FLOOR)

/** How long the move from [from] to [to] takes: the page motion for the whole way, a short fade with Reduce motion. */
fun shelfMorphMs(from:Float,to:Float,reduced:Boolean):Int=((if(reduced)Motion.MICRO else Motion.DRILL)*abs(to-from)).roundToInt()

/**
 * The Shelf's move between rest (0) and the details (1). One linear value drives every element, each reading its own
 * eased window in the draw phase, so nothing is laid out again while it runs and going back is the same path reversed.
 * [open] is the details zone; [returning] is focus back on a cover, which the travelling cover lands on at its ungrown size.
 */
@Stable
class ShelfMorph(private val open:()->Boolean,private val returning:()->Boolean){
 val p=Animatable(0f)
 var reduced=false
 var rtl=false
 /** The Shelf's box, and the box around the details' cover (no layer of its own), read as the cover's layer runs. */
 var container:LayoutCoordinates?=null
 private var placed:LayoutCoordinates?=null
 val place=Modifier.onPlaced{placed=it}
 /** Off a cover or moving: the details are composed (unseen until they come in) and the cover decodes at its size. */
 val expanded by derivedStateOf{!returning()||p.value>0f}
 /** The details are composed and measured ahead, while focus rests on a cover ([DETAILS_AHEAD_MS]): Down opens them ready. */
 var ready by mutableStateOf(false)
 /** The details are laid out under the head, open or ready; otherwise the head fills the Shelf and they are not composed. */
 val laidOut by derivedStateOf{detailsLaidOut(expanded,ready)}
 /**
  * The items under the head composed ahead so far: one more a frame once [ready], so no one frame composes and lays out
  * all of a game's details and sections (round 3 on the TV: 400 to 900 ms at rest, the remote waiting on it).
  */
 var staged by mutableIntStateOf(0)
 /**
  * Once [ready], stages the items under the head up to [ahead], one a [frame]. Called again when [ahead] grows: a page
  * that loads after the first ones were staged still comes in ahead, not all in the frame Down opens it.
  */
 suspend fun stageAhead(ahead:Int,frame:suspend()->Unit){
  androidx.compose.runtime.snapshotFlow{ready}.first{it}
  while(staged<ahead){frame();staged++}
 }

 suspend fun go(details:Boolean){
  val to=if(details)1f else 0f
  p.animateTo(to,tween(shelfMorphMs(p.value,to,reduced),easing=LinearEasing))
 }

 /** The row of covers: slides up and fades out (only fades with Reduce motion). */
 val row=Modifier.graphicsLayer{
  val q=shelfStage(p.value,0f,ROW_END)
  alpha=1f-q
  if(!reduced)translationY=-q*SHELF_COVER.toPx()
  compositingStrategy=CompositingStrategy.ModulateAlpha
 }

 /** The details' cover: drawn only while it moves or is open, from the selected cover's slot in the row to its place. */
 val cover=Modifier.graphicsLayer{
  val v=p.value
  if(reduced||v==0f){alpha=v;return@graphicsLayer}
  val outer=container?.takeIf{it.isAttached};val inner=placed?.takeIf{it.isAttached}
  val box=if(outer!=null&&inner!=null)outer.localPositionOf(inner,Offset.Zero) else return@graphicsLayer
  val t=shelfStage(v,0f,TRAVEL_END)
  val w=SHELF_COVER.toPx()
  val left=if(rtl)outer.size.width-SHELF_START.toPx()-w else SHELF_START.toPx()
  val top=SHELF_TOP.toPx()
  val s=w/size.width
  transformOrigin=TransformOrigin(0f,0f)
  scaleX=s+(1f-s)*t;scaleY=scaleX
  translationX=(left-box.x)*(1f-t);translationY=(top-box.y)*(1f-t)
 }
 /** The facts footer's bottom within the info, set as it is laid out (not per frame). */
 private var factsEnd by mutableFloatStateOf(0f)
 val facts=Modifier.onPlaced{factsEnd=it.positionInParent().y+it.size.height}
 /** The info's height, set as it is laid out (not per frame). */
 private var columnEnd by mutableFloatStateOf(0f)
 val column=Modifier.onPlaced{columnEnd=it.size.height.toFloat()}

 /**
  * The logo, tags, buttons and facts: at rest at the start inset with the facts' bottom SHELF_REST_BOTTOM above the edge of
  * [area], moving by [shift] and up to their place right of the cover; a fade through with Reduce motion.
  */
 fun info(shift:Dp,area:Dp)=Modifier.graphicsLayer{
  val v=p.value
  val away=(if(rtl)1f else -1f)*shift.toPx()
  val down=shelfRestDown(area,factsEnd.toDp(),columnEnd.toDp()).toPx()
  val k=if(reduced)(if(v<0.5f)1f else 0f) else 1f-shelfStage(v,INFO_START,TRAVEL_END)
  if(reduced)alpha=abs(2f*v-1f)
  translationX=away*k;translationY=down*k
 }

 /** The morph has left the rest: read in draw, it changes only as the morph starts or ends. */
 private val moved by derivedStateOf{p.value>0f}
 /**
  * The description, seats and sections: slide and fade in below the cover; focus enters them only while open. At rest
  * they are unseen and record no drawing, so a new game's details cost nothing until Down opens them.
  */
 val details=Modifier.padding(start=SHELF_INFO_START).focusProperties{onEnter={if(!open())cancelFocusChange()}}.focusGroup()
  .drawWithContent{if(moved)drawContent()}.graphicsLayer{
  val v=p.value
  val d=shelfStage(v,DETAILS_START,1f)
  alpha=d
  // At rest, laid out ahead under the info: moved far below, so a tap or the mouse on the info never reaches them.
  translationY=if(v==0f)DETAILS_AWAY else if(reduced)0f else (1f-d)*SHELF_PAGE_TOP.toPx()
  compositingStrategy=CompositingStrategy.ModulateAlpha
 }
}
