package app.mygs.phone.settings

import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.Image
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import app.mygs.ui.BasicText
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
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
import androidx.compose.ui.unit.dp
import app.mygs.phone.LABEL_FIT
import app.mygs.phone.LocalUpright
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.phoneFocus
import app.mygs.receiver.DecodeSupport
import app.mygs.ui.AboutBody
import app.mygs.ui.AboutSizes
import app.mygs.ui.Cue
import app.mygs.ui.MygsColors
import app.mygs.ui.R
import app.mygs.ui.appVersion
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
 * built with. A controller scrolls it with Up and Down; its focus ([entry]) is the first button under the version.
 */
@Composable
fun AboutPane(app:PhoneApp,sup:DecodeSupport?,scroll:ScrollState,entry:FocusRequester,modifier:Modifier){
 Column(modifier.verticalScroll(scroll).padding(12.dp).padding(bottom=LocalBottomRoom.current),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(14.dp)){
  Column(horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(4.dp)){
   Image(painterResource(R.drawable.mygs_box_logo),"MyGS",Modifier.padding(top=4.dp,bottom=8.dp).height(64.dp).aspectRatio(690f/256f,matchHeightConstraintsFirst=true))
   BasicText("All your games in one place. Play them anywhere.",style=Phone.Row.copy(textAlign=androidx.compose.ui.text.style.TextAlign.Center))
   BasicText("Version ${appVersion()}",style=Phone.Caption)
  }
  Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){
   val context=LocalContext.current;val update=app.updates?.button()
   update?.let{b->AboutButton(b.label,Modifier.focusRequester(entry)){b.act?.invoke()}}
   // A phone without a browser has nothing to open it with.
   AboutButton("Privacy",if(update==null)Modifier.focusRequester(entry) else Modifier){runCatching{context.startActivity(Intent(Intent.ACTION_VIEW,Uri.parse(PRIVACY)))}.onFailure{app.cue(Cue.ERROR)}}
  }
  app.updates?.button()?.note?.let{BasicText(it,style=Phone.Caption)}
  AboutBody(app.model,sup,"This phone",R.drawable.ic_smartphone,PHONE_ABOUT,if(LocalUpright.current)2 else 4)
 }
}

private const val PRIVACY="https://files.mygamestation.app/privacy/"
@Composable
private fun AboutButton(label:String,modifier:Modifier,press:()->Unit)=
 Box(modifier.height(Phone.RowHeight).phoneFocus(press).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).padding(horizontal=16.dp),contentAlignment=Alignment.Center){
  BasicText(label,style=Phone.Button,maxLines=1,autoSize=LABEL_FIT)
 }

private val PHONE_ABOUT=AboutSizes(label=Phone.Hint.copy(fontWeight=FontWeight.Bold),partGap=8.dp,
 cardGap=8.dp,cardPad=PaddingValues(8.dp),cardLines=2.dp,chip=32.dp,chipGap=4.dp,note=Phone.Hint,text=Phone.Hint,textLines=3,
 gap=6.dp,source=Phone.Row,sourceIcon=18.dp,sourceGap=16.dp,credit=Phone.Caption.copy(color=MygsColors.Foreground,fontWeight=FontWeight.SemiBold),license=Phone.Caption,creditPad=PaddingValues(horizontal=10.dp,vertical=6.dp))
