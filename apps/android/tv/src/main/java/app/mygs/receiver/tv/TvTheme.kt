package app.mygs.receiver.tv

import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.tween
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.mygs.ui.MygsColors
import app.mygs.ui.ControlSizes
import app.mygs.receiver.BuildConfig

/** The MyGS tokens (docs/design.md section 8) for the TV. */
object Tv {
 // Colours are the shared tokens; sizes and type are the TV's 10-foot ones.
 val Background=MygsColors.Background
 val Surface=MygsColors.Surface
 val Raised=MygsColors.Raised
 val Line=MygsColors.Line
 val Foreground=MygsColors.Foreground
 val Muted=MygsColors.Muted
 val Accent=MygsColors.Accent
 val AccentSoft=MygsColors.AccentSoft
 val Danger=MygsColors.Danger
 val DangerFill=MygsColors.DangerFill
 val Scrim=MygsColors.Scrim
 val Ok=MygsColors.Ok
 val Warn=MygsColors.Warn
 val OnAccent=MygsColors.OnAccent
 val Favorite=MygsColors.Favorite
 val StatFps=MygsColors.StatFps
 val StatNet=MygsColors.StatNet
 val StatCpu=MygsColors.StatCpu
 val StatGpu=MygsColors.StatGpu
 val StatRam=MygsColors.StatRam
 val StatTime=MygsColors.StatTime

 /** Panels, windows, menus, cards and notifications. What shows art takes [app.mygs.ui.ArtShape] instead. */
 val CardRadius=10.dp
 /** Buttons, rows, fields, tabs and tools. */
 val ControlRadius=8.dp
 /** Screen edges: modern TVs do not overscan, so a small margin is enough. */
 val SafeX=24.dp
 val SafeY=20.dp
 /** Where every screen's content starts from the screen's left edge (the Shelf's hero column), so left edges line up. */
 val ContentStart=48.dp

 // Type roles: 28 page title, 20 selected item, 16 screen title, 14 row, 12 caption, 11 hint.
 val PageTitle=TextStyle(fontSize=28.sp,fontWeight=FontWeight.Bold,color=Foreground)
 val ItemTitle=TextStyle(fontSize=20.sp,fontWeight=FontWeight.SemiBold,color=Foreground)
 val ScreenTitle=TextStyle(fontSize=16.sp,fontWeight=FontWeight.SemiBold,color=Foreground)
 val Row=TextStyle(fontSize=14.sp,color=Foreground)
 val Caption=TextStyle(fontSize=12.sp,color=Muted)
 val Hint=TextStyle(fontSize=11.sp,color=Muted)
}

/** The setting controls' sizes on the TV. */
val TvControls=ControlSizes(rowHeight=48.dp,rowPadding=16.dp,rowGrow=if(BuildConfig.LAUNCHER)0.01f else 0.02f,radius=Tv.ControlRadius,cardRadius=Tv.CardRadius,
 row=Tv.Row,section=Tv.ScreenTitle,infoTitle=Tv.ItemTitle,infoText=Tv.Row.copy(color=Tv.Muted,lineHeight=21.sp),caption=Tv.Caption,hint=Tv.Hint,
 sectionIcon=18.dp,choiceMax=200.dp,linkMax=260.dp,sliderWidth=132.dp,sliderValue=84.dp,switchWidth=44.dp,switchHeight=24.dp,knob=18.dp,
 menuItem=40.dp,logo=26.dp,
 // MyGS Launcher also shows Home and the Android Settings card.
 homeItem=if(BuildConfig.LAUNCHER)55.dp else 62.dp,railItem=44.dp)

/**
 * Motion tokens (docs/design.md section 9): one soft ease-out, four durations. Slower than before: focus lifts in at [FOCUS] and settles out at [PEER]; rows, the page's vertical moves and drill-ins take [DRILL].
 */
object Motion {
 const val START_X1=0.22f
 const val START_Y1=0.8f
 const val START_X2=0.24f
 const val START_Y2=1f
 val Easing=CubicBezierEasing(START_X1,START_Y1,START_X2,START_Y2)
 // MyGS TV keeps its own timing (120, 120, 220, 260).
 private val launcher=BuildConfig.LAUNCHER
 val MICRO=if(launcher)160 else 120
 val FOCUS=if(launcher)220 else 120
 val PEER=if(launcher)300 else 220
 val DRILL=if(launcher)340 else 260
 /** Startup uses the shared 120 ms and 220 ms tokens in both flavors. */
 fun <T> startFade(reduced:Boolean=false):FiniteAnimationSpec<T> = tween(startFadeMs(reduced),easing=Easing)
 fun startFadeMs(reduced:Boolean)=if(reduced)120 else 220
 fun <T> startReveal(reduced:Boolean):FiniteAnimationSpec<T> = tween(if(reduced)120 else 260,easing=Easing)
 fun <T> startPulse()=tween<T>(4*220,easing=Easing)
 fun <T> micro():FiniteAnimationSpec<T> = tween(MICRO,easing=Easing)
 fun <T> focus():FiniteAnimationSpec<T> = tween(FOCUS,easing=Easing)
 fun <T> peer():FiniteAnimationSpec<T> = tween(PEER,easing=Easing)
 fun <T> drill():FiniteAnimationSpec<T> = tween(DRILL,easing=Easing)
 /** A page's own move ([DRILL]); while a held key repeats ([TvUi.fastMove]) each newer target is reached at [MICRO]. */
 fun <T> page(fast:Boolean):FiniteAnimationSpec<T> = tween(pageMs(fast),easing=Easing)
 /** How long [page] runs. */
 fun pageMs(fast:Boolean)=if(fast)MICRO else DRILL
}
