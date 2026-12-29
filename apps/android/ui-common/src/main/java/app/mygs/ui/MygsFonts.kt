package app.mygs.ui

import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight

/** MyGS's own fonts for titles (docs/design.md section 8). Text under 16 sp keeps the system's font. */
object MygsFonts {
 /** From 28 sp. */
 val Display=FontFamily(Font(R.font.mygs_display_bold,FontWeight.Bold))
 /** From 16 sp. */
 val Title=FontFamily(Font(R.font.mygs_title_semibold,FontWeight.SemiBold),Font(R.font.mygs_title_bold,FontWeight.Bold))
}
