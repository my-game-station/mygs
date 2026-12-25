package app.mygs.phone.play

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitLongPressOrCancellation
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.AbsoluteRoundedCornerShape
import androidx.compose.foundation.systemGestureExclusion
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChangeIgnoreConsumed
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.input.pointer.util.addPointerInputChange
import androidx.compose.ui.platform.LocalViewConfiguration
import androidx.compose.ui.platform.ViewConfiguration
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import app.mygs.core.virtual.RectDp
import app.mygs.phone.Phone
import app.mygs.ui.MygsColors
import app.mygs.ui.tap

/** The join menu button's bounds within the cutout-safe area. */
private val MENU_RECT=RectDp(8f,8f,52f,52f)

/** Opens the menu while joined as a controller. */
@Composable
fun MenuButton(onOpen:()->Unit,modifier:Modifier=Modifier){
 Box(modifier.offset(MENU_RECT.left.dp,MENU_RECT.top.dp).size((MENU_RECT.right-MENU_RECT.left).dp,(MENU_RECT.bottom-MENU_RECT.top).dp)
  .clip(CircleShape).background(MygsColors.Scrim.copy(alpha=0.55f)).clickable(onClickLabel="Menu",role=Role.Button,onClick=onOpen),contentAlignment=Alignment.Center){
  BasicText("☰",style=Phone.ScreenTitle)
 }
}

internal fun handleUsesSheetBackground(pressed: Boolean, open: Boolean, sheetVisible: Boolean): Boolean =
 pressed || open || sheetVisible

internal fun PanelEdge.innerCorners(radius: Dp) = when (this) {
 PanelEdge.Left -> AbsoluteRoundedCornerShape(topRight = radius, bottomRight = radius)
 PanelEdge.Right -> AbsoluteRoundedCornerShape(topLeft = radius, bottomLeft = radius)
}

/** The handle takes only its own bounds, leaving the surrounding stream available for play. */
@Composable
internal fun PanelHandle(
 modifier: Modifier,
 edge: PanelEdge,
 open: Boolean,
 sheetVisible: Boolean,
 onTap: () -> Unit,
 onDragStart: (Float) -> Unit,
 onDrag: (Float) -> Unit,
 onDragEnd: (Float?) -> Unit,
 onReposition: (Offset?) -> Unit,
 onRepositionEnd: (Offset, Float) -> Unit,
) {
 val start by rememberUpdatedState(onDragStart)
 val drag by rememberUpdatedState(onDrag)
 val end by rememberUpdatedState(onDragEnd)
 val move by rememberUpdatedState(onReposition)
 val drop by rememberUpdatedState(onRepositionEnd)
 val canReposition = !open && !sheetVisible
 var pressed by remember { mutableStateOf(false) }
 val background = if (handleUsesSheetBackground(pressed, open, sheetVisible)) {
  PlayPanelBackground
 } else {
  MygsColors.Scrim.copy(alpha = 0.4f)
 }
 val viewConfiguration=LocalViewConfiguration.current
 val exactBounds=remember(viewConfiguration){object:ViewConfiguration by viewConfiguration{
  override val minimumTouchTargetSize=DpSize.Zero
 }}
 CompositionLocalProvider(LocalViewConfiguration provides exactBounds) {
  Box(modifier.size(Phone.PanelHandleWidth, Phone.PanelHandleHeight).systemGestureExclusion()
   .background(background, edge.innerCorners(Phone.ControlRadius))
   .drawBehind {
    val spacing = Phone.PanelHandleDotSpacing.toPx()
    for (dot in -1..1) {
     drawCircle(MygsColors.Foreground.copy(alpha = 0.45f), Phone.PanelHandleDotRadius.toPx(),
      center = Offset(center.x, center.y + dot * spacing))
    }
   }
   .pointerInput(Unit) {
    // Observe touch even when the tap or drag handler consumes the event.
    try {
     awaitPointerEventScope {
      while (true) {
       pressed = awaitPointerEvent(PointerEventPass.Initial).changes.any { it.pressed }
      }
     }
    } finally {
     pressed = false
    }
   }
   .tap(null, onTap)
   .pointerInput(Unit) {
    val velocity = VelocityTracker()
    var firstDragEvent = true
    detectDragGestures(
     orientationLock = Orientation.Horizontal,
     onDragStart = { down, trigger, _ ->
      velocity.resetTracking()
      velocity.addPointerInputChange(down)
      firstDragEvent = true
      // The sheet includes the initial movement through touch slop.
      start(trigger.position.x - down.position.x)
     },
     onDragEnd = { up ->
      drag(up.positionChangeIgnoreConsumed().x)
      velocity.addPointerInputChange(up)
      end(velocity.calculateVelocity().x)
     },
     onDragCancel = { end(null) },
    ) { change, delta ->
     velocity.addPointerInputChange(change)
     if (!firstDragEvent) drag(delta.x)
     firstDragEvent = false
    }
   }
   .pointerInput(canReposition) {
    if (!canReposition) return@pointerInput
    awaitEachGesture {
     val down = awaitFirstDown(requireUnconsumed = false)
     val held = awaitLongPressOrCancellation(down.id) ?: return@awaitEachGesture
     var movement = Offset.Zero
     try {
      // After the hold, this handler sees Main-pass events before tap and horizontal drag.
      // Consuming them keeps either detector from opening the sheet.
      while (true) {
       val change = awaitPointerEvent().changes.firstOrNull { it.id == held.id } ?: break
       if (change.isConsumed) break
       movement += change.positionChangeIgnoreConsumed()
       change.consume()
       if (!change.pressed) {
        if (movement != Offset.Zero) drop(movement, held.position.x + movement.x)
        break
       }
       move(movement)
      }
     } finally {
      move(null)
     }
    }
   })
 }
}
