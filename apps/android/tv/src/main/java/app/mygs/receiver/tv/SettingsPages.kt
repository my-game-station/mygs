package app.mygs.receiver.tv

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
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import app.mygs.receiver.DecodeSupport
import app.mygs.receiver.LatencyProfile
import app.mygs.ui.R
import app.mygs.core.emulator.*
import app.mygs.core.library.*
import app.mygs.core.panel.*
import app.mygs.core.settings.*
import app.mygs.core.stream.*
import app.mygs.ui.*
import app.mygs.receiver.BuildConfig

// What each Settings category holds on the TV. The names, groups and help follow the desktop
// (core/src/settings_registry.rs); only what a
// receiver decides is here.

/** One row: [key] is unique on the screen. */
class SettingItem(val key:String,val info:SettingInfo,val row:@Composable (Modifier)->Unit)
/** A titled group of rows with the desktop's icon; [logo] keeps the icon's own colours; [heading] draws a page section's own heading instead. */
class SettingGroup(
 val id:String,val title:String,val icon:Int?,val items:List<SettingItem>,val logo:Boolean=false,
 val heading:(@Composable ()->Unit)?=null,
)
/** A shared row drawn with the TV's controls. */
fun RowSpec.tv()=SettingItem(key,info){m->SpecControl(this,m)}
/** Left has nothing left to change on this row: a choice on its first value, a switch that is off, a slider at its minimum. */
fun RowSpec.leftAtStart()=when(this){
 is RowSpec.Pick<*> ->choices.indexOfFirst{it.value==value}<=0
 is RowSpec.Toggle->!value
 is RowSpec.Slider->value<=range.min
 else->false
}
fun RowGroup.tv()=SettingGroup(id,title,(icon as? GroupIcon.Section)?.id?.let(LAUNCHER_ICONS::get)?:icon.res(),rows.map{it.tv()},logo=icon.isLogo())
/** MyGS Launcher's Home sections, each with its own icon (the palette is App's). */
private val LAUNCHER_ICONS=mapOf("launcher:home" to R.drawable.ic_tv,
 "launcher:screensaver" to R.drawable.ic_timer,"launcher:hidden" to R.drawable.ic_eye_off)

/**
 * MyGS Launcher's Home settings; [names] (package to name, read off the main thread) names the hidden apps. [askAdmin]
 * asks to be a device admin and saves that Turn off after choice once granted.
 */
fun homePage(app:TvApp,context:android.content.Context,names:Map<String,String>,askAdmin:(String)->Unit={}):List<RowGroup>{
 val launcher=app.ui.settings.launcher
 fun open(action:String)={runCatching{context.startActivity(android.content.Intent(action))}.recoverCatching{context.startActivity(android.content.Intent(android.provider.Settings.ACTION_SETTINGS))};Unit}
 val admin=Standby.active(context)
 return launcherHomeRows(launcher,launcher.hiddenApps.map{it to (names[it]?:it)}.sortedBy{it.second.lowercase()},
  open(android.provider.Settings.ACTION_HOME_SETTINGS),
  open(android.provider.Settings.ACTION_DREAM_SETTINGS),
  turnOff=if(admin)launcher.turnOffAfter else "off",
  changeTurnOff={v->when{
   v=="off"->{Standby.remove(context);launcher.changeTurnOffAfter(v)}
   // Read now: opening Settings may just have given an unused right back.
   Standby.active(context)->launcher.changeTurnOffAfter(v)
   else->askAdmin(v)
  }})
}

/** The categories the host describes on the TV, by page id (host-described UI stage 1). */
internal val SERVED_PAGES=setOf("app","picture","streaming")

/**
 * The TV's Settings pages from the first online host (form "tv"), else the last served or the bundled ones: the host
 * decides the rows, choices and defaults from this TV's facts and values; this TV keeps a device value where it kept
 * it before and applies the sounds and update checks at once.
 */
fun tvDescribed(app:TvApp,context:android.content.Context):DescribedSettings{
 val s=app.ui.settings
 val bundle=runCatching{context.assets.open("settings/tv.json").bufferedReader().use{it.readText()}}.getOrNull()
 return DescribedSettings("tv",app.model::pageFeature,
  {app.model.views.filter{it.status==HostStatus.ONLINE}.map{it.host.id to it.host.name}},
  DescribedCache(context.getSharedPreferences("settings_pages",android.content.Context.MODE_PRIVATE)),s,
  {deviceFacts(app.support,emptyList(),BuildConfig.LAUNCHER,s.lastCodec)},{id->bundledPage(bundle,id)},app.model::submit,app.ui.post){key,_->
  when(key){
   "appearance.sounds"->{app.ui.sounds.enabled=s.sounds;if(s.sounds)app.ui.cue(Cue.CONFIRM)}
   "appearance.sound_volume"->app.ui.sounds.volume=s.volume/100f
   "updates.check_host"->app.updates?.changeChecks(s.checkHostUpdates)
  }
 }
}

/** A served page with the rows the TV still draws itself where they stood: Automatic bitrate, the update install row. */
fun servedPage(app:TvApp,described:DescribedSettings,id:String)=withChrome(described.groups(id).orEmpty(),app.ui.settings,
 {v->app.ui.settings.changeAutoBitrate(v);described.changed(id,"streaming.bitrate")},updates=if(BuildConfig.UPDATES)app.updates?.group()?.rows.orEmpty() else null)

/** App: the served page, then the device report. */
fun appPage(app:TvApp,described:DescribedSettings,copyReport:()->Unit)=servedPage(app,described,"app")+deviceReportRows(copyReport)

@Composable
fun EmulatorLogo(id:String,size:androidx.compose.ui.unit.Dp=26.dp){
 val logo=emulatorLogo(id)
 if(logo!=null)Image(painterResource(logo),null,Modifier.size(size)) else SettingIcon(R.drawable.ic_package,size,Tv.Muted)
}

/** The online hosts' extensions, or the selected extension's served groups. */
@Composable
fun extensionsPage(app:TvApp,pane:ExtensionPane,opened:()->Unit):List<SettingGroup> {
 val open=pane.open
 if(open==null)return pane.lists.filter{it.value.isNotEmpty()}.map{(host,list)->
  val hostName=app.model.host(host)?.name.orEmpty()
  SettingGroup("host:$host",hostName,R.drawable.ic_monitor,list.map{extension->
   val facts=listOf("Host" to hostName,"Version" to extension.version,"Status" to extension.status)
    .filter{it.second.isNotEmpty()}
   SettingItem(extensionRow(host,extension.id),SettingInfo(extension.name,"",facts)){modifier->
    LinkRow(extension.name,listOf(extension.version,extension.status).filter{it.isNotEmpty()}.joinToString(" · "),
     modifier,leading={EmulatorLogo(extension.id)},onClick={pane.show(host,extension,opened)})
   }
  })
 }
 val page=pane.page?:return emptyList()
 val sections=pane.panelSections()
 val online=app.model.online(open.target.hostId)
 val assets=rememberPageAssets(app.art,open.target.hostId,page,sections,app.model.jobs(open.target.hostId),app.ui.post)
 return sections.map{section->
  val items=section.items.map{item->
   val key="${extensionRow(open.target.hostId,open.target.id)}:${section.id}:${item.id}"
   SettingItem(key,SettingInfo(item.label,item.help.orEmpty())){modifier->
    CompositionLocalProvider(LocalPageAssets provides assets){
     PageItemRow(item.lockedForPage(extensionItemLock(item,online)),page,modifier,
      onValue={pane.change(open.target,section,item,it)},onPress={pane.press(section,item,app::play)})
    }
   }
  }
  SettingGroup(section.id,section.title.orEmpty(),null,items,heading={
   CompositionLocalProvider(LocalPageAssets provides assets){PageSectionHeading(section)}
  })
 }
}

private val ABOUT_LABEL=Tv.Caption.copy(fontWeight=FontWeight.Bold,letterSpacing=0.08.em)
private val ABOUT_GAP=12.dp

/**
 * About, as the desktop's: one centred page across the whole width with no information column.
 * The MyGS mark with its glow, the name, the tagline and the build; what MyGS is; its four points
 * and this TV's own facts as cards with their icons; the stores the games come from with their
 * marks; what the app is built with. Nothing here takes focus: Settings' anchor scrolls [scroll] with Up and Down and
 * presses the update button with A, which looks focused ([armed]) meanwhile.
 */
@Composable
fun AboutPage(app:TvApp,sup:DecodeSupport?,scroll:ScrollState,modifier:Modifier=Modifier,armed:Boolean=false){
 val context=LocalContext.current
 val version=remember{runCatching{context.packageManager.getPackageInfo(context.packageName,0).versionName}.getOrNull()?:""}
 val name=remember{runCatching{android.provider.Settings.Global.getString(context.contentResolver,"device_name")}.getOrNull()?.takeIf{it.isNotBlank()}?:android.os.Build.MODEL?:""}
 val views=app.model.views;val titles=app.model.titles
 val facts=aboutFacts(name,listOfNotNull(android.os.Build.MANUFACTURER,android.os.Build.MODEL).joinToString(" "),android.os.Build.VERSION.RELEASE?:"",sup,views.size,views.count{it.status==HostStatus.ONLINE})
 val sources=remember(titles){aboutSources(titles.flatMap{t->t.copies.map{it.source}})}
 Column(modifier.verticalScroll(scroll).padding(horizontal=8.dp,vertical=16.dp),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(22.dp)){
  Column(horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(4.dp)){
   // The mark alone, as the desktop's icon: the left square of the wordmark already in the APK.
   // Its glow is one gradient drawn under it: no blur and no offscreen pass.
   Image(painterResource(R.drawable.mygs_logo),null,Modifier.padding(bottom=10.dp).size(97.dp,96.dp).drawBehind{
    val c=Offset(size.width/2,size.height*0.62f);val r=size.width*0.75f
    drawCircle(Brush.radialGradient(listOf(Tv.Accent.copy(alpha=0.35f),Color.Transparent),c,r),r,c)
   },alignment=Alignment.CenterStart,contentScale=ContentScale.FillHeight)
   Txt("MyGS",Tv.PageTitle.copy(letterSpacing=0.04.em))
   Txt("All your games in one place. Play them anywhere.",Tv.ItemTitle)
   Row(Modifier.padding(top=6.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
    Txt("Version",Tv.Caption.copy(color=Tv.Foreground,fontWeight=FontWeight.Bold),Modifier.clip(CircleShape).background(Tv.Raised).padding(horizontal=8.dp,vertical=2.dp))
    Txt(version,Tv.Row.copy(color=Tv.Muted))
   }
   app.updates?.button()?.let{b->
    TvButton(b.label,{b.act?.invoke()},Modifier.padding(top=10.dp).focusProperties{canFocus=false},armed=armed)
    // Its line is there without words too, so nothing under it moves.
    Txt(b.note.orEmpty(),Tv.Caption)
   }
  }
  Column(Modifier.widthIn(max=620.dp),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(10.dp)){
   ABOUT_STORY.forEach{Txt(it,Tv.Row.copy(color=Tv.Muted,lineHeight=21.sp,textAlign=TextAlign.Center),maxLines=4)}
  }
  Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min),horizontalArrangement=Arrangement.spacedBy(ABOUT_GAP)){
   ABOUT_POINTS.forEach{(icon,title,text)->AboutCard(icon,null,title,text,Modifier.weight(1f).fillMaxHeight())}
  }
  AboutPart("This TV"){
   Row(Modifier.fillMaxWidth().height(IntrinsicSize.Min),horizontalArrangement=Arrangement.spacedBy(ABOUT_GAP)){
    facts.forEach{f->AboutCard(f.icon,f.label,f.value,f.detail,Modifier.weight(1f).fillMaxHeight())}
   }
  }
  if(sources.isNotEmpty())AboutPart("Your games come from"){
   sources.chunked(4).forEach{line->
    Row(horizontalArrangement=Arrangement.spacedBy(22.dp)){
     line.forEach{s->
      Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
       SourceMark(s,Modifier.size(22.dp))
       Txt(aboutSourceName(s),Tv.Row.copy(fontWeight=FontWeight.SemiBold))
      }
     }
    }
   }
  }
  AboutPart("Built with"){
   ABOUT_CREDITS.chunked(3).forEach{line->
    Row(horizontalArrangement=Arrangement.spacedBy(8.dp)){
     line.forEach{(part,license)->
      Row(Modifier.clip(RoundedCornerShape(Tv.ControlRadius)).background(Tv.Surface).padding(horizontal=12.dp,vertical=8.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
       Txt(part,Tv.Row.copy(fontWeight=FontWeight.SemiBold))
       Txt(license,Tv.Caption.copy(fontWeight=FontWeight.SemiBold))
      }
     }
    }
   }
  }
  Txt("Open source under the MIT license. Made by MyGS contributors.",Tv.Caption)
 }
}

/** A titled part of About: the desktop's small capital label over what it names. */
@Composable
private fun AboutPart(label:String,content:@Composable ()->Unit){
 Column(Modifier.fillMaxWidth(),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(10.dp)){
  Txt(label.uppercase(),ABOUT_LABEL)
  content()
 }
}

/** One card of About: its icon in an accent chip, as the desktop's points, then a title and a line or two. [label] names a fact above its value. */
@Composable
private fun AboutCard(icon:Int,label:String?,title:String,text:String,modifier:Modifier){
 val shape=RoundedCornerShape(Tv.CardRadius)
 Column(modifier.clip(shape).background(Tv.Surface).border(1.dp,Tv.Line,shape).padding(horizontal=12.dp,vertical=14.dp),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(4.dp)){
  Box(Modifier.padding(bottom=6.dp).size(44.dp).clip(CircleShape).background(Tv.AccentSoft),contentAlignment=Alignment.Center){SettingIcon(icon,22.dp,Tv.Accent)}
  if(label!=null)Txt(label,Tv.Caption)
  // Row size: the longest title and a fact such as three codec names stay on one line in a quarter of the page.
  Txt(title,Tv.Row.copy(fontWeight=FontWeight.SemiBold,textAlign=TextAlign.Center),maxLines=2)
  if(text.isNotEmpty())Txt(text,Tv.Caption.copy(lineHeight=17.sp,textAlign=TextAlign.Center),maxLines=4)
 }
}
