package app.mygs.phone.debug

import android.os.Bundle
import android.os.SystemClock
import android.os.Vibrator
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.ui.unit.dp
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.core.content.ContextCompat
import app.mygs.core.group.GroupController
import app.mygs.core.group.GroupView
import app.mygs.core.group.Hints
import app.mygs.core.group.Member
import app.mygs.core.group.NativeGroup
import app.mygs.core.group.NearbyRow
import app.mygs.core.library.LibraryModel
import app.mygs.core.settings.ClientSettings
import app.mygs.core.settings.GameStreamSettings
import app.mygs.core.settings.HostGameValues
import app.mygs.core.virtual.VirtualControllers
import app.mygs.phone.LocalPhone
import app.mygs.phone.PhoneApp
import app.mygs.phone.devices.AddDialog
import app.mygs.phone.devices.AskingDialog
import app.mygs.phone.devices.ConfirmDialog
import app.mygs.phone.devices.DevicesPage
import app.mygs.phone.devices.JoinPlayer
import app.mygs.phone.devices.NameGroupDialog
import app.mygs.phone.devices.MemberMenu
import app.mygs.phone.devices.RefusedDialog
import app.mygs.phone.devices.RemovedDialog
import app.mygs.phone.devices.Rename
import app.mygs.phone.devices.RenameDialog
import app.mygs.phone.devices.RequestDialog
import app.mygs.phone.phoneControls
import app.mygs.phone.play.PhonePlayer
import app.mygs.receiver.AndroidHaptics
import app.mygs.receiver.HapticRouter
import app.mygs.ui.MygsColors
import app.mygs.ui.ArtCache
import app.mygs.ui.LocalControls
import app.mygs.ui.LocalPadMonitor
import app.mygs.ui.Sounds
import app.mygs.ui.group.approverTitle
import app.mygs.ui.group.invitedLine
import app.mygs.ui.group.invitedTitle
import app.mygs.core.group.Screen
import app.mygs.phone.game.GameScreen
import app.mygs.core.group.GroupWords
import app.mygs.core.hosts.PairedHost
import app.mygs.core.library.Game
import app.mygs.core.library.HostView
import app.mygs.core.library.HostStatus
import app.mygs.core.library.NowPlaying
import app.mygs.phone.library.Cover
import app.mygs.core.library.Shown

/**
 * Debug builds only: the pairing screens drawn by the real composables with fixed data, so they can be seen without
 * pairing. `--es state` alone, group, asking, name-group, approving, approving-focused, invited, rename, leave, removed, add, menu or refused.
 * The group is never started and nothing is sent: every action does nothing.
 */
class PairingLookActivity:ComponentActivity(){
 override fun onCreate(savedInstanceState:Bundle?){
  super.onCreate(savedInstanceState)
  // As PhoneActivity: immersive, so the screens are shot as the owner sees them.
  androidx.core.view.WindowCompat.setDecorFitsSystemWindows(window,false)
  androidx.core.view.WindowInsetsControllerCompat(window,window.decorView).hide(androidx.core.view.WindowInsetsCompat.Type.systemBars())
  val state=intent.getStringExtra("state")?:"alone"
  val settings=ClientSettings(this)
  val post:(()->Unit)->Unit={runOnUiThread(it)}
  val group=GroupController(NativeGroup,filesDir.absolutePath,"Pixel","phone",ContextCompat.getMainExecutor(this))
  val model=LibraryModel({emptyList()},{it()},post,clientSettings=settings)
  val haptics=HapticRouter(AndroidHaptics(getSystemService(Vibrator::class.java))){SystemClock.elapsedRealtime()}
  val games=GameStreamSettings(getSharedPreferences("look_games",MODE_PRIVATE),getSharedPreferences("look_tv",MODE_PRIVATE))
  val app=PhoneApp(model,group,settings,VirtualControllers(getSharedPreferences("look_virtual",MODE_PRIVATE)),ArtCache(this,model,ArtCache.phoneBytes(this)),
   PhonePlayer(haptics,{org.json.JSONObject()},"look"),Sounds(this),LocalPadMonitor(),post,exit={finish()},joiner=JoinPlayer(haptics,"look"),
   games=games,hostValues=HostGameValues(games,{_,_,_,_->null},{},{60},post))
  if(state=="playing"||state.startsWith("page-"))previewPlaying(app,yours=state=="page-yours")
  setContent{
   CompositionLocalProvider(LocalPhone provides app,LocalControls provides phoneControls(app)){
    Box(Modifier.fillMaxSize().background(MygsColors.Background)){when(state){
     "playing"->PlayingTiles(app)
     "page-tv","page-yours"->GameScreen(app,app.model.titles.first{it.name=="Starfall Rally"}.key)
     else->Look(state,app)
    }}
   }
  }
 }
}

private fun member(id:String,name:String,kind:String,self:Boolean=false)=Member(id,name,kind,true,self,ByteArray(0),Hints())

private val NEARBY=listOf(NearbyRow("a","studybook",group=false,kind="computer"),NearbyRow("b","Home",group=true,devices=3))
private val HOME=GroupView("g","Home",listOf(member("m1","Pixel","phone",self=true),member("m2","GamingPc","computer"),member("m3","Living room","tv")))

@androidx.compose.runtime.Composable
private fun Look(state:String,app:PhoneApp){
 val first=remember{FocusRequester()}
 val inGroup=state in setOf("group","rename","leave","add","menu")
 DevicesPage(app,if(inGroup)HOME else null,if(inGroup)listOf(NEARBY[0],NearbyRow("c","denlaptop",group=false,kind="computer")) else NEARBY,
  "Pixel",System.currentTimeMillis(),emptyList(),{first}){}
 when(state){
  "asking"->AskingDialog(7,"GamingPc",100){}
  "name-group"->{var name by remember{mutableStateOf("Home")};NameGroupDialog(name,{name=it},{}){}}
  "approving","approving-focused"->RequestDialog(approverTitle("GamingPc",null),null,listOf(7,42,88),"r",{},{},
   if(state=="approving-focused")Modifier.focusProperties{canFocus=true} else Modifier,secondsLeft=100)
  "invited"->{val s=Screen.Invited("r","Home","GamingPc",listOf(7,42,88));RequestDialog(invitedTitle(s),invitedLine(s),s.choices,s.request,{},{},secondsLeft=100)}
  "rename"->RenameDialog(Rename.Group("Home"),{}){}
  "leave"->ConfirmDialog("Leave the Home group?","Leave",{}){}
  "removed"->RemovedDialog{}
  "menu"->MemberMenu(app,HOME.members[1],null,System.currentTimeMillis()){}
  "refused"->RefusedDialog(GroupWords.refusal("busy","GamingPc",null)){}
  "add"->AddDialog(listOf(NEARBY[0],NearbyRow("c","denlaptop",group=false,kind="computer")),{}){}
 }
}

private val NAMES=listOf("Hollow Pines","Starfall Rally","Tide Runner","Ember Keep")

/**
 * The group's now-playing look from a fixed library and table: `playing` the tiles, `page-tv` the game page of a game the
 * TV plays, `page-yours` one this phone plays. Nothing is asked of any host.
 */
private fun previewPlaying(app:PhoneApp,yours:Boolean){
 val host=PairedHost("h","GamingPc","192.0.2.1:9",ByteArray(0))
 val games=NAMES.map{n->Game("h",n,n,n,installed=true,ready=true,running=n=="Starfall Rally",source="steam",hasLogo=false)}
 app.model.preview(listOf(HostView(host,HostStatus.ONLINE,games,libraryKnown=true)))
 app.model.previewNowPlaying(listOf(NowPlaying("h","Starfall Rally",if(yours)"Pixel" else "Living room","d",yours,false)))
}

@androidx.compose.runtime.Composable
private fun PlayingTiles(app:PhoneApp){
 androidx.compose.foundation.layout.Row(Modifier.fillMaxSize().background(MygsColors.Background).padding(32.dp),
  horizontalArrangement=androidx.compose.foundation.layout.Arrangement.spacedBy(20.dp),verticalAlignment=androidx.compose.ui.Alignment.CenterVertically){
  app.model.titles.sortedBy{NAMES.indexOf(it.name)}.forEach{t->
   val g=t.copies.first()
   Cover(app,Shown(t,g),120.dp){}
  }
 }
}
