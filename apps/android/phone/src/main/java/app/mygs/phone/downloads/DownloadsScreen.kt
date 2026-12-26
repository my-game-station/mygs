package app.mygs.phone.downloads

import androidx.compose.foundation.Image
import app.mygs.core.updates.UpdateRow
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import app.mygs.core.art.ArtKind
import app.mygs.core.library.*
import app.mygs.phone.Answer
import app.mygs.phone.DialogButton
import app.mygs.phone.DialogFocus
import app.mygs.phone.EntryFocus
import app.mygs.phone.LocalBottomRoom
import app.mygs.phone.LocalUpright
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.Route
import app.mygs.phone.devices.MygsDialog
import app.mygs.phone.phoneFocus
import app.mygs.ui.MygsColors
import app.mygs.ui.ArtShape
import app.mygs.ui.BasicText
import app.mygs.ui.Cue
import app.mygs.ui.ProgressLine
import app.mygs.ui.R
import app.mygs.ui.rememberArt
import app.mygs.ui.tr
import kotlinx.coroutines.delay

/** How many jobs of the hosts still have work to do, for the tab's number. */
internal fun jobsAtWork(views:List<HostView>)=views.sumOf{v->if(v.status!=HostStatus.ONLINE)0 else v.jobs.count{!it.isFinished()&&(it.category=="downloads"||it.category=="background")}}

/** A card's line: the device, how far it is and how long it takes; one that ended, how and when. */
internal fun downloadLine(row:JobRow,device:String,online:Boolean,nowMs:Long):String {
 val job=row.job
 if(job.isFinished()){val f=finishedParts(row);return listOf(device,f.word,f.detail,agoText(job.updated,nowMs)).filter{it.isNotEmpty()}.joinToString(" · ")}
 val running=online&&job.state=="running"
 // A step ("Signing in to Steam") stands without a percent, and so does a queued job.
 val percent=row.fraction?.takeIf{job.jobStep()==null&&job.state!="queued"}?.let{"${Math.round(it*100)}%"}
 return listOfNotNull(device,if(online)row.word else "Offline",percent,if(running)etaText(job.eta) else null,row.detail,if(running)speedText(job.rate) else null).filter{it.isNotEmpty()}.joinToString(" · ")
}

/**
 * Downloads: what the group's devices download, install and check, as on the PC and the TV: Downloading now, Queued
 * and Finished, one card per job with its device. A newer version of this app stands over them. The jobs are read while the page is in front.
 */
@Composable
fun DownloadsScreen(app:PhoneApp){
 val model=app.model
 var now by remember{mutableLongStateOf(System.currentTimeMillis())}
 val busy=remember{mutableStateMapOf<String,Boolean>()}
 var cancelling by remember{mutableStateOf<Pair<JobRow,String>?>(null)}
 val lifecycle=LocalLifecycleOwner.current.lifecycle
 LaunchedEffect(Unit){lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED){
  // One read of a host at a time: a slow one is not asked again on top.
  val asked=HashSet<String>()
  while(true){
   model.views.filter{it.status==HostStatus.ONLINE}.forEach{v->val id=v.host.id
    if(asked.add(id))model.submit{val jobs=model.jobList(id);app.post{asked-=id;if(jobs!=null&&model.host(id)!=null)model.downloadJobs[id]=jobs}}
   }
   now=System.currentTimeMillis();delay(JOBS_READ_MS)
  }
 }}
 val views=model.views.filter{it.status!=HostStatus.REMOVED}
 // Until the first answer, what the library read.
 val rows=jobRows(views.map{it.host.id to (model.downloadJobs[it.host.id]?:it.jobs)},tidy=true)
 val first=remember{FocusRequester()}
 EntryFocus(first,late=rows.isEmpty())
 val edge=if(LocalUpright.current)4.dp else 12.dp
 val update=app.updates?.row()
 if(rows.isEmpty())return Column(Modifier.fillMaxSize()){
 update?.let{UpdateLine(it,Modifier.padding(start=edge,end=edge,top=8.dp),Modifier.focusRequester(first))}
 Column(Modifier.weight(1f).fillMaxWidth(),verticalArrangement=Arrangement.spacedBy(12.dp,Alignment.CenterVertically),horizontalAlignment=Alignment.CenterHorizontally){
  Image(painterResource(R.drawable.ic_download),null,Modifier.size(28.dp),colorFilter=ColorFilter.tint(MygsColors.Muted))
  BasicText("No downloads",style=Phone.ScreenTitle)
  Box((if(update==null)Modifier.focusRequester(first) else Modifier).phoneFocus({app.go(Route.Library)}).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).height(Phone.RowHeight).padding(horizontal=16.dp),Alignment.Center){BasicText("Open Library",style=Phone.Row)}
 }
 }
 val sections=downloadSections(rows)
 val top=(sections.now+sections.queued+sections.finished).first()
 val libraries=views.map{it.host.id to it.games}
 fun act(row:JobRow,action:String){
  val key="${row.hostId}:${row.job.id}"
  if(busy[key]==true)return
  busy[key]=true
  model.submit{
   val ok=when(action){"pause"->model.pauseJob(row.hostId,row.job);"resume"->model.resumeJob(row.hostId,row.job);else->model.cancelJob(row.hostId,row.job)}
   // Shown at once, not at the next read.
   val jobs=if(ok)model.jobList(row.hostId) else null
   app.post{busy-=key;if(!ok)app.cue(Cue.ERROR) else if(jobs!=null)model.downloadJobs[row.hostId]=jobs}
  }
 }
 fun LazyListScope.section(title:String,list:List<JobRow>){
  if(list.isEmpty())return
  item(key=title){BasicText(title,Modifier.padding(start=4.dp,top=8.dp),style=Phone.ScreenTitle)}
  items(list,key={"${it.hostId}:${it.job.id}"}){row->
   val view=views.first{it.host.id==row.hostId}
   val game=remember(row.job,libraries){jobGame(row.job,view.games,libraries.filter{it.first!=row.hostId}.flatMap{it.second})}
   val title=game?.let{g->model.titles.firstOrNull{t->t.copies.any{it.hostId==g.hostId&&it.id==g.id}}}
   // A job the host sent without a title is named by its library game.
   val name=row.job.displayTitle?.let{row.title}?:game?.name?:row.title
   DownloadCard(app,row,name,game,view.host.name,view.status==HostStatus.ONLINE,now,if(update==null&&row===top)Modifier.focusRequester(first) else Modifier,
    title?.let{t->{app.go(Route.Game(t.key))}}){a->if(a=="cancel")cancelling=row to name else act(row,a)}
  }
 }
 LazyColumn(Modifier.fillMaxSize(),app.downloadsList,PaddingValues(start=edge,end=edge,top=8.dp,bottom=16.dp+LocalBottomRoom.current),verticalArrangement=Arrangement.spacedBy(8.dp)){
  update?.let{item(key="update"){UpdateLine(it,Modifier,Modifier.focusRequester(first))}}
  item(key="summary"){BasicText(summaryLine(rows),Modifier.padding(start=4.dp),style=Phone.Caption)}
  section("Downloading now",sections.now);section("Queued",sections.queued);section("Finished",sections.finished)
 }
 // The question goes when the job ended while it stood.
 cancelling?.let{(row,name)->if(rows.none{it.hostId==row.hostId&&it.job.id==row.job.id&&"cancel" in jobActions(it.job)})cancelling=null
  else CancelDialog(row.job,name,{cancelling=null}){cancelling=null;act(row,"cancel")}}
}

/** The newer version of this app: what it is or how far its update came, and its button, which keeps its place and focus meanwhile. */
@Composable
private fun UpdateLine(row:UpdateRow,modifier:Modifier,entry:Modifier)=
 Row(modifier.fillMaxWidth().clip(RoundedCornerShape(Phone.CardRadius)).background(MygsColors.Surface).padding(start=12.dp,end=8.dp,top=8.dp,bottom=8.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){
  BasicText(row.text,Modifier.weight(1f),style=Phone.Row.copy(fontWeight=FontWeight.SemiBold),maxLines=2,overflow=TextOverflow.Ellipsis)
  Box(entry.phoneFocus({row.act?.invoke()}).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).height(Phone.RowHeight).padding(horizontal=16.dp),Alignment.Center){
   BasicText(row.button,style=Phone.Row.copy(color=if(row.act==null)MygsColors.Muted else MygsColors.Foreground),maxLines=1)
  }
 }

/** One job: its game's cover, its name, its line and its bar; at the end its buttons. A tap or A opens the game's page, when it has one. */
@Composable
private fun DownloadCard(app:PhoneApp,row:JobRow,name:String,game:Game?,device:String,online:Boolean,now:Long,entry:Modifier,open:(()->Unit)?,act:(String)->Unit){
 val job=row.job
 val outcome=if(job.isFinished())finishedParts(row).outcome else null
 val actions=if(online&&job.id.isNotEmpty())jobActions(job) else emptyList()
 Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(Phone.CardRadius)).background(MygsColors.Surface).padding(end=10.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(10.dp)){
  // The game beside its buttons, not around them: focus does not move from an item into itself.
  Row(entry.weight(1f).phoneFocus(open,Phone.CardRadius,grow=0f).padding(10.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){
  JobCover(app,job,game)
  Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(4.dp)){
   BasicText(name,style=Phone.Row.copy(fontWeight=FontWeight.SemiBold),maxLines=1,overflow=TextOverflow.Ellipsis)
   BasicText(downloadLine(row,device,online,now),style=Phone.Caption.copy(color=if(outcome==Outcome.FAILED||job.state=="needs_owner")MygsColors.Danger else MygsColors.Muted),maxLines=2,overflow=TextOverflow.Ellipsis)
   ProgressLine(when(outcome){null->row.fraction;Outcome.DONE->1f;Outcome.FAILED->row.fraction?:0f;Outcome.CANCELLED->0f},online&&job.state=="running",
    when(outcome){null->MygsColors.Accent;Outcome.DONE->MygsColors.Ok;else->MygsColors.Danger},MygsColors.Line,Modifier.padding(top=2.dp).height(4.dp).clip(CircleShape),JOBS_READ_MS.toInt())
  }
  if(actions.isEmpty()&&open!=null)Image(painterResource(R.drawable.ic_chevron_right),null,Modifier.size(16.dp),colorFilter=ColorFilter.tint(MygsColors.Muted))
  }
  actions.forEach{a->
   val again=a=="resume"&&coverJobActions(job).toggle!="Resume"
   RoundButton(when{a=="pause"->R.drawable.ic_pause;again->R.drawable.ic_rotate_ccw;a=="resume"->R.drawable.ic_play;else->R.drawable.ic_x},
    when{a=="pause"->"Pause";again->"Retry";a=="resume"->"Resume";else->"Cancel"}){act(a)}
  }
 }
}

@Composable
private fun RoundButton(icon:Int,label:String,press:()->Unit)=
 Box(Modifier.size(44.dp).phoneFocus(press,22.dp).clip(CircleShape).background(Color.White.copy(alpha=0.08f)).semantics{contentDescription=tr(label)},Alignment.Center){
  Image(painterResource(icon),null,Modifier.size(18.dp),colorFilter=ColorFilter.tint(MygsColors.Foreground))
 }

/** The game's cover, or an icon for a tool or an emulator. */
@Composable
private fun JobCover(app:PhoneApp,job:GameJob,game:Game?)=Box(Modifier.size(COVER,COVER*1.5f).clip(ArtShape).background(MygsColors.Raised),Alignment.Center){
 val cover=rememberArt(app.art,game,ArtKind.COVER,with(LocalDensity.current){COVER.roundToPx()},app.post)
 if(cover!=null)Image(cover,null,Modifier.fillMaxSize(),contentScale=ContentScale.Crop,filterQuality=FilterQuality.Low)
 else Image(painterResource(when(job.kind){"tool_install"->R.drawable.ic_wrench;"extension-install"->R.drawable.ic_package;else->R.drawable.ic_download}),null,Modifier.size(20.dp),colorFilter=ColorFilter.tint(MygsColors.Muted))
}
private val COVER=48.dp

/** Cancel asks first and opens on the answer that keeps the work; what was fetched stays, so neither answer is red. */
@Composable
private fun CancelDialog(job:GameJob,name:String,close:()->Unit,cancel:()->Unit){
 val words=cancelWords(job)
 val keep=remember{FocusRequester()}
 DialogFocus(keep)
 MygsDialog(close){
  BasicText("Cancel $name?",style=Phone.ScreenTitle.copy(textAlign=TextAlign.Center),maxLines=2,overflow=TextOverflow.Ellipsis)
  Row(horizontalArrangement=Arrangement.spacedBy(12.dp)){
   DialogButton(words.keep,Answer.MAIN,Modifier.width(150.dp).focusRequester(keep),Cue.BACK,close)
   DialogButton(words.cancel,Answer.PLAIN,Modifier.width(150.dp),onClick=cancel)
  }
 }
}
