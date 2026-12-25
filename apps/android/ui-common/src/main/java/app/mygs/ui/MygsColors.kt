package app.mygs.ui

import androidx.compose.ui.graphics.Color
import app.mygs.core.stream.EndTone

/** The MyGS colour tokens (docs/design.md section 8), shared by the TV and phone apps. */
object MygsColors {
 val Background=Color(0xFF151A21)
 val Surface=Color(0xFF1B222C)
 val Raised=Color(0xFF242C38)
 val Line=Color(0xFF303A48)
 val Foreground=Color(0xFFF3F6FA)
 val Muted=Color(0xFFA2ADBD)
 val Accent=Color(0xFF4C8DFF)
 val AccentSoft=Color(0xFF223959)
 val Danger=Color(0xFFF5A5A5)
 /** The fill of a destructive button or mark, with [Foreground] on it (5:1); [Danger] is for text on the page and its surfaces. */
 val DangerFill=Color(0xFFB4443F)
 /** The dim over a screen or the video, drawn at each place's own alpha. */
 val Scrim=Color.Black
 val Ok=Color(0xFF7FD6A4)
 val Warn=Color(0xFFF2C46D)
 val OnAccent=Color(0xFF0B1220)
 /** The heart of a favorite game (style.css `--favorite`). */
 val Favorite=Color(0xFFFF4D5E)
 // The performance figures' own hues, one per kind, so each is found at a glance; Warn and Danger mark a bad value.
 val StatFps=Ok
 val StatNet=Color(0xFF6CCFF6)
 val StatCpu=Color(0xFF7AA7FF)
 val StatGpu=Color(0xFFB794F6)
 val StatRam=Color(0xFFF59AC8)
 val StatTime=Color(0xFF9FB3C8)
 val StatPhone=Color(0xFFE8B98A)
 /** The colour of a line that says how a game ended: neutral is muted, never red. */
 fun forTone(tone:EndTone)=when(tone){
  EndTone.NEUTRAL->Muted
  EndTone.WARN->Warn
  EndTone.ERROR->Danger
 }
}
