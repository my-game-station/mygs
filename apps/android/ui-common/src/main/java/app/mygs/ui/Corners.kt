package app.mygs.ui

import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.isSpecified

/** Covers, app tiles and everything else that shows art: their corner is this share of the short side, in every app. */
const val ART_SHARE=0.08f
/** [ART_SHARE] as a shape. */
val ArtShape=RoundedCornerShape(percent=(ART_SHARE*100).toInt())
/** [ART_SHARE] where a look takes its corner as a Dp: [cornerPx] turns it into the drawn size's own corner. */
val ArtCorner=Dp.Unspecified

/** This corner in pixels on something [size] large. */
fun Dp.cornerPx(density:Density,size:Size)=if(isSpecified)with(density){toPx()} else size.minDimension*ART_SHARE
