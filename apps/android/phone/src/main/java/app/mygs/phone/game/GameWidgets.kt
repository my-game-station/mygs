package app.mygs.phone.game

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.mygs.core.art.ArtKind
import app.mygs.core.library.*
import app.mygs.core.panel.aboutSections
import app.mygs.core.virtual.VirtualController
import app.mygs.phone.LocalUpright
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.PhoneLook
import app.mygs.phone.phoneFocus
import app.mygs.ui.ArtShape
import app.mygs.ui.BasicText
import app.mygs.ui.Cue
import app.mygs.ui.MygsColors
import app.mygs.ui.R
import app.mygs.ui.Spinner
import app.mygs.ui.heartPath
import app.mygs.ui.rememberArt
import app.mygs.ui.tr

/** What lies on the soft picture upright: it shows through. */
private val GLASS=Color.White.copy(alpha=0.09f)

/** More, upright: round, beside the heart. */
@Composable
internal fun RoundMore(modifier:Modifier,onClick:()->Unit)=
 Box(modifier.size(Phone.RowHeight).semantics{contentDescription=tr("More")}.phoneFocus(onClick,radius=Phone.RowHeight/2,grow=0.08f).clip(CircleShape).background(MygsColors.Raised),Alignment.Center){
  Image(painterResource(R.drawable.ic_ellipsis),null,Modifier.size(20.dp),colorFilter=ColorFilter.tint(MygsColors.Foreground))
 }

/** A row upright that opens a page: what it is and how it stands now. */
@Composable
internal fun PageLink(icon:Int,label:String,value:String,modifier:Modifier,onClick:()->Unit)=
 Row(modifier.fillMaxWidth().phoneFocus(onClick,grow=0.02f).clip(RoundedCornerShape(Phone.ControlRadius)).background(GLASS).height(48.dp).padding(horizontal=14.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){
  Image(painterResource(icon),null,Modifier.size(18.dp),colorFilter=ColorFilter.tint(MygsColors.Foreground))
  BasicText(label,Modifier.weight(1f),style=Phone.Row,maxLines=1)
  BasicText(value,Modifier.widthIn(max=180.dp),style=Phone.Caption.copy(color=MygsColors.Foreground,fontWeight=FontWeight.SemiBold),maxLines=1,overflow=TextOverflow.Ellipsis)
  Image(painterResource(R.drawable.ic_chevron_right),null,Modifier.size(14.dp),colorFilter=ColorFilter.tint(MygsColors.Muted))
 }

@Composable
internal fun PageButton(label:String,modifier:Modifier,primary:Boolean=false,danger:Boolean=false,busy:Boolean=false,cue:Cue=Cue.CONFIRM,onClick:()->Unit){
 Box(modifier.phoneFocus(onClick,cue=cue,look=if(primary||danger)PhoneLook.GLOW else PhoneLook.FLAT).clip(RoundedCornerShape(Phone.ControlRadius)).background(if(danger)MygsColors.DangerFill else if(primary)MygsColors.Accent else MygsColors.Raised)
  .height(Phone.RowHeight).widthIn(min=if(primary)128.dp else 88.dp).padding(horizontal=14.dp),Alignment.Center){
  val ink=if(primary)MygsColors.OnAccent else MygsColors.Foreground
  Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
   if(busy)Spinner(16.dp,ink)
   BasicText(label,style=Phone.Button.copy(color=ink,fontWeight=FontWeight.Normal),maxLines=1,overflow=TextOverflow.Ellipsis)
  }
 }
}

/** The favorite heart: an outline, filled and red when the title is a favorite (every copy, on its host). */
@Composable
internal fun Heart(on:Boolean,onClick:()->Unit){
 Box(Modifier.size(Phone.RowHeight).semantics{contentDescription=tr(if(on)"Remove favorite" else "Add favorite")}
  .phoneFocus(onClick,radius=Phone.RowHeight/2,grow=0.08f).clip(CircleShape).background(MygsColors.Raised),Alignment.Center){
  Canvas(Modifier.size(20.dp)){
   val heart=heartPath(size.width)
   if(on)drawPath(heart,MygsColors.Favorite) else drawPath(heart,MygsColors.Foreground,style=Stroke(2f*size.width/24f,join=StrokeJoin.Round))
  }
 }
}

/** The game's default virtual controller, the last of the buttons; a tap or A opens the list. */
@Composable
internal fun ControllerButton(vc:VirtualController,modifier:Modifier,onClick:()->Unit){
 Row(modifier.phoneFocus(onClick).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).height(Phone.RowHeight)
  .widthIn(max=240.dp).padding(horizontal=12.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
  Image(painterResource(R.drawable.ic_gamepad_2),"Controller",Modifier.size(18.dp),colorFilter=ColorFilter.tint(MygsColors.Muted))
  BasicText(vc.name,Modifier.weight(1f,fill=false),style=Phone.Button.copy(fontWeight=FontWeight.Normal),maxLines=1,overflow=TextOverflow.Ellipsis)
  Image(painterResource(R.drawable.ic_chevron_right),null,Modifier.size(14.dp),colorFilter=ColorFilter.tint(MygsColors.Muted))
 }
}

/**
 * About, below the first screen (the TV's and the desktop's facts): the cover beside the description and the facts
 * in their sections. One card, focusable, so a controller scrolls down to it.
 */
@Composable
internal fun About(app:PhoneApp,title:Title,game:Game,host:String){
 val px=with(LocalDensity.current){120.dp.roundToPx()}
 val cover=rememberArt(app.art,game,ArtKind.COVER,px,app.post)
 val upright=LocalUpright.current
 val sections=aboutSections(game.source,game.facts,host,game.installed)
 Column(Modifier.fillMaxWidth().phoneFocus(null,radius=Phone.CardRadius,grow=0.01f).clip(RoundedCornerShape(Phone.CardRadius))
  .background(if(upright)GLASS else MygsColors.Surface.copy(alpha=0.8f)).padding(16.dp),verticalArrangement=Arrangement.spacedBy(12.dp)){
  BasicText("About",style=Phone.ScreenTitle)
  Row(horizontalArrangement=Arrangement.spacedBy(20.dp)){
   // Upright the words need the width, and the picture is the page.
   if(!upright)Box(Modifier.size(120.dp,180.dp).clip(ArtShape).background(MygsColors.Raised)){
    if(cover!=null)Image(cover,title.name,Modifier.fillMaxSize(),contentScale=ContentScale.Crop,filterQuality=FilterQuality.Low)
   }
   Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(12.dp)){
    if(game.facts.description.isNotEmpty())BasicText(game.facts.description,style=Phone.Row.copy(lineHeight=Phone.Row.fontSize*1.45f),maxLines=12,overflow=TextOverflow.Ellipsis)
    // The sections side by side: Game, Installation; upright one under the other.
    FlowRow(horizontalArrangement=Arrangement.spacedBy(24.dp),verticalArrangement=Arrangement.spacedBy(12.dp),maxItemsInEachRow=if(upright)1 else 2){
     sections.forEach{(name,lines)->
      Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(4.dp)){
       BasicText(name,style=Phone.Caption.copy(color=MygsColors.Foreground,fontWeight=FontWeight.SemiBold))
       lines.forEach{(label,value)->
        Row(horizontalArrangement=Arrangement.spacedBy(8.dp)){
         BasicText(label,Modifier.width(96.dp),style=Phone.Caption,maxLines=1)
         BasicText(value,style=Phone.Caption.copy(color=MygsColors.Foreground),maxLines=2,overflow=TextOverflow.Ellipsis)
        }
       }
      }
     }
    }
   }
  }
 }
}
