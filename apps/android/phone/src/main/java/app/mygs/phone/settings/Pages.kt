package app.mygs.phone.settings

import androidx.compose.foundation.Image
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import app.mygs.ui.BasicText
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.mygs.core.library.HostStatus
import app.mygs.core.settings.ABOUT_CREDITS
import app.mygs.phone.LocalUpright
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.phoneFocus
import app.mygs.receiver.DecodeSupport
import app.mygs.ui.ABOUT_POINTS
import app.mygs.ui.MygsColors
import app.mygs.ui.R
import app.mygs.ui.aboutFacts
import app.mygs.ui.aboutSourceName
import app.mygs.ui.aboutSources
import app.mygs.ui.SourceMark
import app.mygs.phone.LocalBottomRoom

/** The categories, as the TV's with Input and Stats added, with the desktop's icons; [about] explains a category before a row is chosen. */
/** [brief]: what is in it, in the list upright. */
enum class Cat(val id:String,val label:String,val icon:Int,val brief:String,val about:String){
 APP("app","App",R.drawable.ic_palette,"Language, motion, sounds","Look and navigation sounds on this phone."),
 PICTURE("picture","Picture",R.drawable.ic_monitor,"Resolution, frame rate and HDR","What this phone asks a host to send, and how it fits the screen."),
 STREAMING("streaming","Streaming",R.drawable.ic_radio,"Quality, sound, network","How a game reaches this phone."),
 INPUT("input","Input",R.drawable.ic_gamepad_2,"On-screen controller, vibration","The on-screen controller, vibration, buttons and sticks."),
 STATS("stats","Stats",R.drawable.ic_gauge,"The performance bar","The performance bar over a game."),
 EXTENSIONS("extensions","Add-ons",R.drawable.ic_package,"Each emulator's own settings","Choose an add-on to adjust this phone's own settings."),
 ABOUT("about","About",R.drawable.ic_info,"Version and licenses",""),
}

fun settingsCategory(id:String):Cat=Cat.entries.firstOrNull{it.id==id}?:Cat.APP

@Composable
fun Icon(res:Int,size:Int=16,tint:androidx.compose.ui.graphics.Color?=MygsColors.Muted,modifier:Modifier=Modifier)=
 Image(painterResource(res),null,modifier.size(size.dp),colorFilter=tint?.let{ColorFilter.tint(it)})

/**
 * About, as the TV's and the desktop's, in cards that scroll: the MyGS mark, the version, what MyGS
 * is, its four points, this phone's own facts, where the games come from and what the app is
 * built with. A controller scrolls it with Up and Down; its focus ([entry]) is the update button under the version.
 */
@Composable
fun AboutPane(app:PhoneApp,sup:DecodeSupport?,scroll:ScrollState,entry:FocusRequester,modifier:Modifier){
 val context=LocalContext.current
 val version=remember{runCatching{context.packageManager.getPackageInfo(context.packageName,0).versionName}.getOrNull()?:""}
 val name=remember{runCatching{android.provider.Settings.Global.getString(context.contentResolver,"device_name")}.getOrNull()?.takeIf{it.isNotBlank()}?:android.os.Build.MODEL?:""}
 val views=app.model.views;val titles=app.model.titles
 val facts=aboutFacts(name,listOfNotNull(android.os.Build.MANUFACTURER,android.os.Build.MODEL).joinToString(" "),android.os.Build.VERSION.RELEASE?:"",sup,views.size,views.count{it.status==HostStatus.ONLINE},R.drawable.ic_smartphone)
 val sources=remember(titles){aboutSources(titles.flatMap{t->t.copies.map{it.source}})}
 Column(modifier.verticalScroll(scroll).padding(12.dp).padding(bottom=LocalBottomRoom.current),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(14.dp)){
  Column(horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(4.dp)){
   Image(painterResource(R.drawable.mygs_box_logo),"MyGS",Modifier.padding(top=4.dp,bottom=8.dp).height(64.dp).aspectRatio(770f/256f,matchHeightConstraintsFirst=true))
   BasicText("All your games in one place. Play them anywhere.",style=Phone.Row.copy(textAlign=androidx.compose.ui.text.style.TextAlign.Center))
   BasicText("Version $version",style=Phone.Caption)
  }
  app.updates?.button()?.let{b->
   Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){
    Box(Modifier.focusRequester(entry).height(Phone.RowHeight).phoneFocus({b.act?.invoke()}).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).padding(horizontal=16.dp),contentAlignment=Alignment.Center){
     BasicText(b.label,style=Phone.Row.copy(fontWeight=FontWeight.SemiBold),maxLines=1)
    }
    b.note?.let{BasicText(it,style=Phone.Caption)}
   }
  }
  Cards(ABOUT_POINTS.map{(icon,title,text)->Triple(icon,null as String?,title to text)})
  Part("This phone"){Cards(facts.map{Triple(it.icon,it.label,it.value to it.detail)})}
  if(sources.isNotEmpty())Part("Your games come from"){
   sources.chunked(if(LocalUpright.current)2 else 4).forEach{line->
    Row(horizontalArrangement=Arrangement.spacedBy(16.dp)){
     line.forEach{s->
      Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
       SourceMark(s,Modifier.size(18.dp))
       BasicText(aboutSourceName(s),style=Phone.Row)
      }
     }
    }
   }
  }
  Part("Built with"){
   // The QR scanner ships only in the phone app.
   (ABOUT_CREDITS+listOf("CameraX" to "Apache-2.0","ZXing" to "Apache-2.0")).chunked(if(LocalUpright.current)2 else 4).forEach{line->
    Row(horizontalArrangement=Arrangement.spacedBy(6.dp)){
     line.forEach{(part,license)->
      Row(Modifier.clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Surface).padding(horizontal=10.dp,vertical=6.dp),horizontalArrangement=Arrangement.spacedBy(6.dp)){
       BasicText(part,style=Phone.Caption.copy(color=MygsColors.Foreground,fontWeight=FontWeight.SemiBold))
       BasicText(license,style=Phone.Caption)
      }
     }
    }
   }
  }
  BasicText("Open source under the MIT license. Made by MyGS contributors.",style=Phone.Hint)
 }
}

@Composable
private fun Part(label:String,content:@Composable ()->Unit){
 Column(Modifier.fillMaxWidth(),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(8.dp)){
  BasicText(label.uppercase(),style=Phone.Hint.copy(fontWeight=FontWeight.Bold))
  content()
 }
}

/** A row of cards: an icon in an accent chip, an optional small label, a title and a line. */
@Composable
private fun Cards(cards:List<Triple<Int,String?,Pair<String,String>>>){
 // Upright two stand side by side.
 val rows=if(LocalUpright.current)cards.chunked(2) else listOf(cards)
 rows.forEach{line->Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min),horizontalArrangement=Arrangement.spacedBy(8.dp)){
  line.forEach{(icon,label,text)->
   val shape=RoundedCornerShape(Phone.CardRadius)
   Column(Modifier.weight(1f).fillMaxHeight().clip(shape).background(MygsColors.Surface).border(1.dp,MygsColors.Line,shape).padding(8.dp),
    horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(2.dp)){
    Box(Modifier.padding(bottom=4.dp).size(32.dp).clip(CircleShape).background(MygsColors.AccentSoft),contentAlignment=Alignment.Center){Icon(icon,16,MygsColors.Accent)}
    if(label!=null)BasicText(label,style=Phone.Hint)
    BasicText(text.first,style=Phone.Row.copy(fontWeight=FontWeight.SemiBold,textAlign=TextAlign.Center),maxLines=2,overflow=TextOverflow.Ellipsis)
    if(text.second.isNotEmpty())BasicText(text.second,style=Phone.Hint.copy(textAlign=TextAlign.Center),maxLines=3,overflow=TextOverflow.Ellipsis)
   }
  }
 }}
}
