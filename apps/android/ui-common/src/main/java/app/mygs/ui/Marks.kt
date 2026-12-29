package app.mygs.ui

import androidx.compose.ui.unit.Dp
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.ui.unit.dp
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.Color
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.Image
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.res.painterResource

/**
 * The logo of a store, or of an emulator that has one of ours, by its name or id (`assets/brand/stores`): the
 * same on the PC, the phone and the TV. Null for any other source. Without colour for a game that is not [installed].
 */
fun storeLogo(source:String,installed:Boolean=true):Int? =when(source.lowercase().filter{it.isLetterOrDigit()}){
 "steam"->if(installed)R.drawable.store_steam else R.drawable.store_steam_plain
 "epic","epicgames","epicgamesstore"->if(installed)R.drawable.store_epicgames else R.drawable.store_epicgames_plain
 "gog"->if(installed)R.drawable.store_gog else R.drawable.store_gog_plain
 "amazon","amazongames"->if(installed)R.drawable.store_amazon else R.drawable.store_amazon_plain
 "ps5","kytyps5","kytyps5"->if(installed)R.drawable.store_kytyps5 else R.drawable.store_kytyps5_plain
 "astroport"->if(installed)R.drawable.store_astroport else R.drawable.store_astroport_plain
 else->null
}

/** MyGS's logo, the blue cross with the name, [height] tall with the drawing's own margin. */
@Composable
fun MygsLogo(height:Dp)=Image(painterResource(R.drawable.mygs_logo),"MyGS",Modifier.height(height).aspectRatio(321f/144f,matchHeightConstraintsFirst=true))

/** A source's mark: its [storeLogo], for a game with that game's [installed], else its extension's own [badge] once that is there, else a plain controller. */
@Composable
fun SourceMark(source:String,modifier:Modifier,badge:ImageBitmap?=null,name:String?=null,installed:Boolean=true,onCover:Boolean=false){
 val logo=storeLogo(source,installed)
 val said=name?.let(::tr)
 if(logo!=null)Image(painterResource(logo),said,modifier)
 else if(badge!=null)Image(badge,said,modifier,filterQuality=FilterQuality.Medium)
 else Box(modifier){
  // The only mark that is lines alone: straight on a light cover a thin dark edge keeps it readable, as the heart's.
  if(onCover)for((x,y) in EDGE)Image(painterResource(R.drawable.mark_other),null,Modifier.matchParentSize().offset(x,y),colorFilter=ColorFilter.tint(Color.Black.copy(alpha=0.4f)))
  Image(painterResource(R.drawable.mark_other),said,Modifier.matchParentSize())
 }
}

/** A heart filling a square [size] wide (Lucide `heart`, drawn on a 24 grid). */
fun heartPath(size:Float)=Path().apply{
 val s=size/24f
 moveTo(12*s,20.5f*s)
 cubicTo(5*s,15*s,2*s,11.5f*s,2*s,8*s);cubicTo(2*s,5*s,4.3f*s,3*s,7*s,3*s);cubicTo(9*s,3*s,10.9f*s,4.1f*s,12*s,5.8f*s)
 cubicTo(13.1f*s,4.1f*s,15*s,3*s,17*s,3*s);cubicTo(19.7f*s,3*s,22*s,5*s,22*s,8*s);cubicTo(22*s,11.5f*s,19*s,15*s,12*s,20.5f*s)
 close()
}
private val EDGE=listOf((-0.75).dp to 0.dp,0.75.dp to 0.dp,0.dp to (-0.75).dp,0.dp to 1.dp)
