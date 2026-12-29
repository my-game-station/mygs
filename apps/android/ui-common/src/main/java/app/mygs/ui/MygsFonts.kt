package app.mygs.ui

import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight

/** MyGS's own fonts for titles and buttons (docs/design.md section 8). Other text under 16 sp keeps the system's font. */
object MygsFonts {
 /** From 28 sp. */
 val Display=FontFamily(Font(R.font.mygs_display_bold,FontWeight.Bold))
 /** From 16 sp. */
 val Title=FontFamily(Font(R.font.mygs_title_semibold,FontWeight.SemiBold),Font(R.font.mygs_title_bold,FontWeight.Bold))
 /** Button labels under 16 sp. */
 val Text=FontFamily(Font(R.font.mygs_text_regular,FontWeight.Normal),Font(R.font.mygs_text_semibold,FontWeight.SemiBold),Font(R.font.mygs_text_bold,FontWeight.Bold))
}
