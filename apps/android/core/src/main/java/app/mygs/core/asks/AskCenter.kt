package app.mygs.core.asks

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.mygs.core.panel.PageFeature
import org.json.JSONObject

/** A question and the host that asks it. */
data class HostAsk(val hostId:String,val host:String,val ask:Ask){
 val key get()="$hostId:${ask.id}"
 /** What shows once: a question its host asks again, or the one that follows it, keeps its id and gets another revision. */
 internal val asked get()="$key#${ask.revision}"
}
/** A request to join the group: decided by its members with the three numbers, never a host's question. */
data class JoinAsk(val request:String,val title:String,val from:String)

/** What the toast shows. */
sealed interface AskToast{
 data class Question(val ask:HostAsk):AskToast
 data class Join(val ask:JoinAsk):AskToast
}

/**
 * The open questions of every online host, and which of them shows by itself now: each once, one at a
 * time, as its host's [Ask.form] says, never while this device plays ([playing]) or its host does ([Ask.hold]). A toast
 * that leaves and a window that closes are no answers: the question stays in [open] until its host closes it. A
 * question already open when the app started is no longer something this device just did, so its window is a toast.
 *
 * All state is on the UI thread; [call] runs on [submit]'s.
 */
class AskCenter(
 private val call:PageFeature,
 /** Online hosts: id to name. */
 private val hosts:()->List<Pair<String,String>>,
 private val submit:(()->Unit)->Unit,
 private val post:(()->Unit)->Unit,
 private val playing:()->Boolean={false},
 /** Questions shown by themselves before, kept over a restart of the app. */
 seen:Collection<String> = emptyList(),
 private val keepSeen:(List<String>)->Unit={},
 /** An answer was taken: its message, and Play again when the host says so. */
 private val done:(HostAsk,Answered.Done)->Unit={_,_->},
 private val refused:()->Unit={},
 /** Runs a block on the UI thread after so many ms. */
 private val later:(Long,()->Unit)->Unit={_,_->},
){
 /** Newest first. */
 var open by mutableStateOf(emptyList<HostAsk>());private set
 var join by mutableStateOf<JoinAsk?>(null);private set
 var toast by mutableStateOf<AskToast?>(null);private set
 var window by mutableStateOf<HostAsk?>(null);private set
 /** The join request's numbers are open. */
 var numbers by mutableStateOf(false);private set
 /** The notifications list is open: what waits is in it, so no toast covers it. */
 var listed by mutableStateOf(false);private set
 /** Answers on their way; false once the person left the question meanwhile: its reply then starts and opens nothing. */
 private val sending=mutableStateMapOf<String,Boolean>()
 private val errors=mutableStateMapOf<String,String>()
 /** The answer to [ask] is on its way: its buttons do nothing meanwhile. */
 fun sending(ask:HostAsk)=ask.key in sending
 /** Why [ask]'s last answer was not taken. */
 fun error(ask:HostAsk)=errors[ask.key]
 /** How many wait for an answer: the bell's number. */
 val waiting get()=open.size+if(join!=null)1 else 0

 private val served=HashMap<String,List<Ask>>()
 private val seen=LinkedHashSet(seen)
 /** Open before this run of the app read their host: never a window by themselves. */
 private val older=HashSet<String>()
 /** Hosts whose last read got no answer: the next round asks again. */
 private val failed=HashSet<String>()
 /** Hosts being read; true when asked for again meanwhile. */
 private val reading=HashMap<String,Boolean>()
 /** Counts answers per host: a read sent before one ended may still list it. */
 private val turns=HashMap<String,Int>()
 /** Opened as soon as its host lists it: host to a test of the question. */
 private var wanted:Pair<String,(Ask)->Boolean>?=null
 /** A Play that asks its host first ([beforePlay]): the copy, what starts it, and the question it waits on once there is one. */
 private inner class Launch(val host:String,val game:String,val go:()->Unit){var ask:String?=null}
 private var launch by mutableStateOf<Launch?>(null)
 /** Play of this copy waits for its host's question: the button shows it is busy. */
 fun starting(host:String,game:String)=launch?.let{it.host==host&&it.game==game}==true

 /** Reads every online host's questions, or [host]'s. */
 fun refresh(host:String?=null){
  val online=hosts().map{it.first}
  if(served.keys.retainAll(online.toSet()))publish()
  (if(host==null)online else listOf(host).filter{it in online}).forEach(::read)
 }

 /**
  * What the regular round reads: a host not read since it came online or whose last read failed, and one with a question whose change no
  * notification tells: held back while a game runs there, or answered on it. Every other change comes from
  * [HostNotices], or from what this device just did.
  */
 fun tick(){
  val online=hosts().map{it.first}
  if(served.keys.retainAll(online.toSet()))publish() else show()
  online.filter{h->h in failed||served[h]?.any{it.hold||it.onHost}!=false}.forEach(::read)
 }

 private fun read(host:String){
  if(host in reading){reading[host]=true;return}
  reading[host]=false
  val turn=turns[host]
  submit{
   val asks=parseAsks(runCatching{call(host,"GET",ASKS,askBody(),null)}.getOrNull())
   post{
    val again=reading.remove(host)==true||turn!=turns[host]
    if(asks==null)failed+=host else failed-=host
    if(asks!=null&&turn==turns[host]&&hosts().any{it.first==host}){
     if(host !in served)asks.forEach{older+=HostAsk(host,"",it).asked}
     served[host]=asks
     publish()
     wanted?.takeIf{it.first==host}?.let{(_,test)->
      if(!again)wanted=null
      open.firstOrNull{it.hostId==host&&test(it.ask)}?.let{wanted=null;if(!playing())openWindow(it)}
     }
    }
    if(again)read(host)
   }
  }
 }

 private fun publish(){
  val names=hosts().toMap()
  open=served.flatMap{(id,asks)->names[id]?.let{n->asks.map{HostAsk(id,n,it)}}.orEmpty()}.sortedByDescending{it.ask.created}
  // Closed elsewhere closes here; another revision takes the place of the one shown.
  window=window?.let{w->open.firstOrNull{it.key==w.key}}?.also{saw(it.asked)}
  (toast as? AskToast.Question)?.let{t->toast=open.firstOrNull{it.key==t.ask.key}?.also{saw(it.asked)}?.let(AskToast::Question)}
  errors.keys.retainAll(open.map{it.key}.toSet())
  show()
  answeredFirst()
 }

 /** Shows the next question that has not shown by itself yet, unless one shows. */
 fun show(){
  if(playing()){toast=null;window=null;numbers=false;launch=null;return}
  val next=open.filter{!it.ask.hold&&it.ask.form!=null&&it.asked !in seen}.sortedBy{it.ask.created}
  if(window==null&&!numbers)next.firstOrNull{it.ask.form==AskForm.WINDOW&&it.asked !in older}?.let{openWindow(it);return}
  if(listed){next.forEach{saw(it.asked)};join?.let{saw(it.request)};return}
  if(toast!=null||window!=null||numbers)return
  join?.takeIf{it.request !in seen}?.let{saw(it.request);toast=AskToast.Join(it);return}
  next.firstOrNull{it.ask.form!=AskForm.WINDOW||it.asked in older}?.let{saw(it.asked);toast=AskToast.Question(it)}
 }
 private fun saw(key:String){
  if(!seen.add(key))return
  while(seen.size>SEEN)seen.remove(seen.first())
  keepSeen(seen.toList())
 }

 /** The group's request to answer now, or none. */
 fun joins(next:JoinAsk?){
  if(next?.request==join?.request){join=next;return}
  join=next;numbers=false
  if(toast is AskToast.Join)toast=null
  show()
 }

 /** The toast's time is over: its question waits in the list. */
 fun toastLeft(){toast=null;show()}
 fun openWindow(ask:HostAsk){if((toast as? AskToast.Question)?.ask?.key==ask.key)toast=null;saw(ask.asked);window=ask}
 /** Closed unanswered. */
 fun closeWindow(){window?.key?.let{if(it in sending)sending[it]=false};window=null;answeredFirst();show()}
 fun openNumbers(){if(toast is AskToast.Join)toast=null;numbers=join!=null}
 fun closeNumbers(){numbers=false;show()}
 /** The app left the front, or another game is played: a Play that waits for its question no longer starts, nor one that an answer on its way asks for. */
 fun dropPlay(){launch=null;sending.keys.toList().forEach{sending[it]=false}}
 /** The owner went elsewhere (Home): what shows closes, and a Play that waits for its question is dropped. */
 fun leave(){dropPlay();window=null;numbers=false;show()}
 /** The list takes the toast's place. */
 fun openList(){listed=true;toast=null;show()}
 fun closeList(){listed=false;show()}

 /** The newest open question about [game] on [host]. */
 fun about(host:String,game:String)=open.firstOrNull{it.hostId==host&&it.ask.game==game}
 /** Reads [host] now and opens its question about [game], also one closed before: Play or Uninstall just asked. */
 fun askAbout(host:String,game:String){wanted=host to {a->a.game==game&&a.mine};refresh(host)}

 /**
  * Asks [host] whether something is to be answered before [game] starts, shows it, then runs [go]: after an answer and
  * the questions that follow it, after closing it, and after [LAUNCH_MS] without a reply. A question never stops Play;
  * another Play takes its place.
  */
 fun beforePlay(host:String,game:String,go:()->Unit){
  if(starting(host,game))return
  dropPlay()
  val mine=Launch(host,game,go);launch=mine
  later(LAUNCH_MS){if(launch===mine&&mine.ask==null)start(mine)}
  submit{
   val reply=runCatching{call(host,"POST","$ASKS/launch",askBody().put("game",game),null)}.getOrNull()
   val ask=reply?.takeIf{it.status==200}?.let{runCatching{parseAsk(JSONObject(it.text).optJSONObject("ask"))}.getOrNull()}
   post{
    if(launch!==mine)return@post
    val name=hosts().firstOrNull{it.first==host}?.second
    if(ask==null||name==null)return@post start(mine)
    turns[host]=(turns[host]?:0)+1
    served[host]=served[host].orEmpty().filter{it.id!=ask.id}+ask
    // One this device cannot answer (no question, or every answer locked) waits in the list.
    if(ask.question==null||ask.form==null||playing()){publish();return@post start(mine)}
    val shown=HostAsk(host,name,ask)
    mine.ask=shown.key;saw(shown.asked);toast=null;window=shown
    publish()
   }
  }
 }
 /** Checked now, not when Play was pressed: it never starts over what plays since, nor on a host that went away. */
 private fun start(l:Launch){launch=null;if(!playing()&&hosts().any{it.first==l.host})l.go()}
 /** Runs the waiting Play once its question no longer shows. */
 private fun answeredFirst(){
  launch?.takeIf{it.ask!=null&&window?.key!=it.ask}?.let(::start)
 }

 fun answer(ask:HostAsk,choice:String,values:Map<String,Any?> = emptyMap()){
  if(ask.key in sending)return
  sending[ask.key]=true;errors.remove(ask.key)
  submit{
   val reply=runCatching{call(ask.hostId,"POST","$ASKS/${ask.ask.id}/answer",answerBody(ask.ask,choice,values),null)}.getOrNull()
   post{
    val stayed=sending.remove(ask.key)==true
    turns[ask.hostId]=(turns[ask.hostId]?:0)+1
    val result=parseAnswer(reply,ask.host)
    when(result){
     is Answered.Done->{
      // The next question takes the place of the one a Play waits on.
      val starts=launch?.takeIf{it.ask==ask.key}
      if(starts!=null&&result.next!=null)starts.ask="${ask.hostId}:${result.next.id}"
      closed(ask,result.next,stayed)
      // Taken, but its host may ask again at once (an upload that failed): then it opens again.
      if(result.next==null&&starts==null&&stayed)wanted=ask.hostId to {it.id==ask.ask.id}
      val play=result.play&&stayed&&starts==null&&!playing()
      if(play)dropPlay()
      done(ask,result.copy(play=play))
     }
     Answered.Over->closed(ask,null)
     Answered.Changed->{}
     is Answered.Refused->{errors[ask.key]=result.text;refused()}
    }
    refresh(ask.hostId)
   }
  }
 }
 /** [ask] left; [next] follows it where it was answered, or waits in the list when the person did not stay ([show]). */
 private fun closed(ask:HostAsk,next:Ask?,show:Boolean=true){
  served[ask.hostId]=served[ask.hostId].orEmpty().filter{it.id!=ask.ask.id&&it.id!=next?.id}+listOfNotNull(next)
  if(next!=null){
   saw(HostAsk(ask.hostId,ask.host,next).asked)
   (toast as? AskToast.Question)?.let{if(it.ask.key==ask.key)toast=null}
   if(show)window=HostAsk(ask.hostId,ask.host,next)
  }
  publish()
 }
 private companion object{const val SEEN=200;const val LAUNCH_MS=6_000L}
}
