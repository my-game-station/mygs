package app.mygs.phone.play

import android.content.SharedPreferences

internal enum class PanelEdge(val openingDirection: Int) {
 Left(1), Right(-1),
}

private const val DEFAULT_HEIGHT_FRACTION = 0.125f

internal data class PanelHandlePosition(val edge: PanelEdge, val heightFraction: Float) {
 fun top(playHeight: Float, handleHeight: Float): Float =
  clampHandleTop(heightFraction * playHeight, playHeight, handleHeight)
}

internal fun clampHandleTop(top: Float, playHeight: Float, handleHeight: Float): Float =
 top.coerceIn(0f, (playHeight - handleHeight).coerceAtLeast(0f))

internal fun nearestPanelEdge(x: Float, playWidth: Float, current: PanelEdge): PanelEdge =
 when {
  x < playWidth / 2 -> PanelEdge.Left
  x > playWidth / 2 -> PanelEdge.Right
  else -> current
 }

internal fun releasedHandlePosition(
 x: Float, top: Float, playWidth: Float, playHeight: Float, handleHeight: Float, current: PanelEdge,
): PanelHandlePosition = PanelHandlePosition(
 nearestPanelEdge(x, playWidth, current),
 if (playHeight > 0f) clampHandleTop(top, playHeight, handleHeight) / playHeight else DEFAULT_HEIGHT_FRACTION,
)

internal class PanelHandlePreferences(private val prefs: SharedPreferences) {
 fun load(): PanelHandlePosition {
  val edge = if (prefs.getBoolean("panel_handle_on_left", false)) PanelEdge.Left else PanelEdge.Right
  val height = prefs.getFloat("panel_handle_height_fraction", DEFAULT_HEIGHT_FRACTION)
  return PanelHandlePosition(edge, height.takeIf { it in 0f..1f } ?: DEFAULT_HEIGHT_FRACTION)
 }

 fun save(position: PanelHandlePosition) {
  prefs.edit()
   .putBoolean("panel_handle_on_left", position.edge == PanelEdge.Left)
   .putFloat("panel_handle_height_fraction", position.heightFraction)
   .apply()
 }
}
