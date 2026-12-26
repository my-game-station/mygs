package app.mygs.core.updates

import android.app.Activity
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import android.view.inputmethod.InputMethodManager
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.mygs.core.hosts.PairedHost
import app.mygs.core.library.LibraryModel
import app.mygs.core.settings.ClientSettings
import app.mygs.core.settings.GroupIcon
import app.mygs.core.settings.RowGroup
import app.mygs.core.settings.RowSpec
import app.mygs.core.settings.SettingInfo
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest
import java.util.UUID

/**
 * Shared foreground update flow. An APK comes from a paired host that carries a newer one, or from the public releases
 * ([online]); the newer version wins, and a host's when both have the same. [online] is null in a build those releases
 * cannot update, because it has another signing key. [notice] shows the one notice of a new version, or with null takes it away.
 */
class ClientUpdates(
 private val activity:Activity,
 private val scope:CoroutineScope,
 private val model:LibraryModel,
 private val settings:ClientSettings,
 private val online:ReleaseSource?,
 private val notice:(String?)->Unit={},
 private val playing:()->Boolean,
):AutoCloseable {
 private sealed interface Offer{val version:String}
 private data class HostOffer(val host:PairedHost,val apk:UpdatePackage):Offer{override val version get()=apk.version}
 private data class OnlineOffer(val file:ReleaseFile):Offer{override val version get()=file.version}
 /** About's one update button: its [label], what it does ([act], null while it is busy) and how the last press went. */
 data class Button(val label:String,val note:String?,val act:(()->Unit)?)
 private data class Check(val at:Long,val delay:Long)
 private val manager=activity.packageManager
 private val installer=manager.packageInstaller
 private val packageName=activity.packageName
 private val installed=runCatching{installedVersion()}.getOrNull()
 private val installedName=runCatching{manager.getPackageInfo(packageName,0).versionName}.getOrNull()
 private val offers=mutableStateMapOf<String,HostOffer>()
 private val prefs=activity.getSharedPreferences("updates",Context.MODE_PRIVATE)
 private val memory=UpdateMemory(prefs)
 private var published by mutableStateOf(online?.let{source->installedName?.let{memory.found(source.app,it)}}?.let(::OnlineOffer))
 private var checkingOnline=false
 private var watch:Job?=null
 /** A check the user asked for: running, then what it found when that is no update. */
 private var asked by mutableStateOf(false)
 private var answer by mutableStateOf<String?>(null)
 private val checked=mutableMapOf<String,Check>()
 private val checking=mutableSetOf<String>()
 private var activeOffer by mutableStateOf<Offer?>(null)
 private var status by mutableStateOf<String?>(null)
 private var working by mutableStateOf(false)
 private var percent by mutableStateOf(0)
 private var task:Job?=null
 private var waiting by mutableStateOf<Offer?>(null)
 private var sessionId by mutableStateOf<Int?>(null)
 private var confirmation:Intent?=null
 private val news=UpdateNews(prefs)
 private var foreground=false
 /** The app is in front and its own start is over. */
 private var settled=false
 private var closed=false
 // Scope the mutable status PendingIntent to this app and to this activity instance.
 private val resultAction="${activity.packageName}.UPDATE.${UUID.randomUUID()}"
 private val receiver=object:BroadcastReceiver(){
  override fun onReceive(context:Context,intent:Intent){
   val id=sessionId?:return
   if(intent.action!=resultAction||intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID,-1)!=id)return
   when(val result=intent.getIntExtra(PackageInstaller.EXTRA_STATUS,PackageInstaller.STATUS_FAILURE)){
    PackageInstaller.STATUS_PENDING_USER_ACTION->{
     confirmation=confirmationIntent(intent)
     if(confirmation==null)finishInstall("Installer unavailable") else prompt()
    }
    PackageInstaller.STATUS_SUCCESS->{
     offers.clear()
     published=null
     finishInstall("Update installed")
    }
    PackageInstaller.STATUS_FAILURE_ABORTED->finishInstall("Update cancelled")
    else->{
     Log.w(TAG,"Package installer returned status $result")
     finishInstall("Update failed")
    }
   }
  }
 }

 init{
  val filter=IntentFilter(resultAction)
  @Suppress("DEPRECATION")
  if(Build.VERSION.SDK_INT>=33)activity.registerReceiver(receiver,filter,Context.RECEIVER_NOT_EXPORTED)
  else activity.registerReceiver(receiver,filter)
  model.updateContact=::contact
  // A process killed mid-update leaves its APK and installer session behind; only this class makes either.
  scope.launch(Dispatchers.IO){
   activity.cacheDir.listFiles{f->f.name.startsWith("mygs-update-")}?.forEach{it.delete()}
   installer.mySessions.forEach{abandon(it.sessionId)}
  }
 }

 fun group():RowGroup {
  val current=current()
  return RowGroup("updates","Updates",GroupIcon.Section("downloads"),listOfNotNull(
   RowSpec.Toggle("updates.check_host",SettingInfo("Check for updates","Check online and on paired hosts for a newer version of MyGS."),
    settings.checkHostUpdates,::changeChecks),
   current?.takeIf{!playing()}?.let{
    RowSpec.Link("updates.install",SettingInfo("Update available (${it.version})",
     "Download the new version. Android asks you to confirm installation."),
     status?: "Update",open=if(working)null else { { request(it) } })
   },
  ))
 }

 /** For About, beside the version. */
 fun button():Button {
  val current=current()
  return when{
   asked->Button("Check for updates","Checking",null)
   current==null->Button("Check for updates",status?:answer,::check)
   else->Button("Update to ${current.version}",status,if(working)null else { { request(current) } })
  }
 }

 /** The top of Downloads, there as long as a newer version is. */
 fun row():UpdateRow? = current()?.let{offer->
  updateRow(offer.version,installedName,when{
   working->if(waiting!=null)UpdateStep.ALLOW else if(sessionId!=null)UpdateStep.CONFIRM else UpdateStep.DOWNLOAD
   status!=null->UpdateStep.STOPPED
   else->UpdateStep.READY
  },status,percent){request(offer)}
 }

 private fun current():Offer? = activeOffer?:bestOffer(
  offers.values.filter(::available).maxByOrNull{it.apk.app.code},published){it.version}

 /** The check the user asks for: at once, and also with the automatic ones off. */
 private fun check(){
  if(asked||closed||playing())return
  asked=true
  answer=null
  status=null
  scope.launch{
   try{
    val hosts=model.views.filter{model.online(it.host.id)}.mapNotNull{contact(it.host,true,asked=true)}
    val reached=checkOnline(asked=true)
    hosts.joinAll()
    current()?.let{news.seen(it.version,System.currentTimeMillis())}?:run{answer=if(reached)"Up to date" else "Could not check for updates"}
   }finally{asked=false}
  }
 }

 /** Tells of a newer version by itself; not over a game, nor while the person already deals with it. */
 private fun announce(){
  val version=current()?.version?:return notice(null)
  news.next(version,quiet=!settled||!free()||working||asked,System.currentTimeMillis())?.let(notice)
 }

 /** Reads the public list when it is due ([UpdateMemory]) or [asked] for; false when it was not read. */
 private suspend fun checkOnline(asked:Boolean=false,opened:Boolean=false):Boolean {
  val source=online?:return true
  val current=installedName?:return false
  if(closed||model.frozen||!asked&&(!foreground||!settings.checkHostUpdates||playing()))return false
  if(!asked&&(checkingOnline||!memory.due(System.currentTimeMillis(),opened)))return false
  checkingOnline=true
  try{
   val found=withContext(Dispatchers.IO){runCatching{source.newest(current)}}
   found.exceptionOrNull()?.let{Log.w(TAG,"Could not read the public releases",it)}
   if(closed||!asked&&!settings.checkHostUpdates)return false
   val now=System.currentTimeMillis()
   if(found.isSuccess){
    val file=found.getOrNull()
    published=file?.let(::OnlineOffer)
    memory.good(now,file)
   }else memory.failed(now)
   return found.isSuccess
  }finally{checkingOnline=false}
 }

 /** Turns the automatic checks on or off, and nothing else: what is known and an update under way stay. Settings calls it after keeping `updates.check_host`. */
 fun changeChecks(enabled:Boolean){
  settings.changeCheckHostUpdates(enabled)
  if(enabled){
   model.views.filter{model.online(it.host.id)}.forEach{contact(it.host,false)}
   scope.launch{checkOnline();announce()}
  }
 }

 private fun contact(host:PairedHost,reconnected:Boolean,asked:Boolean=false):Job? {
  val current=installed?:return null
  if(closed||model.frozen||!foreground||!asked&&!settings.checkHostUpdates||playing()||!paired(host))return null
  val now=SystemClock.elapsedRealtime()
  val previous=checked[host.id]
  if(!reconnected&&previous!=null&&now-previous.at<previous.delay)return null
  if(!checking.add(host.id))return null
  return scope.launch {
   try{
    val reply=withContext(Dispatchers.IO){model.feature(host.id,"GET",current.infoPath)}
    if(closed||!asked&&!settings.checkHostUpdates||!paired(host))return@launch
    val apk=if(reply?.status==200)runCatching{
     UpdatePackage.parse(JSONObject(String(reply.body,Charsets.UTF_8)),current)
    }.onFailure{Log.w(TAG,"Invalid update metadata")}.getOrNull() else null
    if(apk!=null)offers[host.id]=HostOffer(host,apk) else if(reply!=null)offers.remove(host.id)
    val interval=if(reply?.status in listOf(200,400,404))CHECK_MS else RETRY_MS
    checked[host.id]=Check(now,interval)
    offers.keys.filter{model.host(it)==null}.forEach{offers.remove(it)}
    announce()
   }finally{checking.remove(host.id)}
  }
 }

 private fun paired(host:PairedHost)=model.host(host.id)?.let{
  it.certificate.contentEquals(host.certificate)
 }==true
 private fun available(candidate:Offer)=when(candidate){
  is HostOffer->paired(candidate.host)&&model.online(candidate.host.id)
  is OnlineOffer->true
 }
 private fun free()=canPromptForUpdate(foreground&&!closed,playing(),typing=false)
 /** Android's prompt comes on its own once the download ends, so it also waits for the end of typing. */
 private fun mayPrompt()=canPromptForUpdate(foreground&&!closed,playing(),
  activity.getSystemService(InputMethodManager::class.java)?.isAcceptingText==true)

 fun resume(){
  foreground=true
  if(sessionId!=null)prompt()
  watch?.cancel()
  watch=scope.launch{
   // After the app's own start: first what is known already, then a look for more.
   delay(SETTLE_MS)
   settled=true
   announce()
   delay(START_MS)
   var opened=true
   while(true){checkOnline(opened=opened);opened=false;announce();delay(WATCH_MS)}
  }
  waiting?.let{
   waiting=null
   if(manager.canRequestPackageInstalls()&&free()&&available(it))download(it)
   else{clearWork();status="Allow installs to update"}
  }
 }
 fun pause(){foreground=false;settled=false;watch?.cancel()}

 /** Keep user confirmation and starting a game mutually exclusive. A game can supersede a download. */
 fun beforePlay():Boolean {
  // Android's prompt that still waits for the end of typing gives way; one that is open does not.
  if(confirmation!=null)finishInstall("Update paused")
  if(sessionId!=null)return false
  task?.cancel()
  return true
 }

 private fun request(candidate:Offer){
  if(!free()||working||!available(candidate))return
  notice(null)
  activeOffer=candidate
  if(manager.canRequestPackageInstalls()){
   download(candidate)
   return
  }
  working=true
  waiting=candidate
  status="Allow installs to update"
  Toast.makeText(activity,"Allow MyGS to install apps, then return to continue.",Toast.LENGTH_LONG).show()
  try{
   activity.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,Uri.fromParts("package",packageName,null)))
  }catch(error:Exception){
   Log.w(TAG,"Could not open Android install access settings",error)
   waiting=null
   clearWork()
   status="Install settings unavailable"
  }
 }

 private fun download(candidate:Offer){
  working=true
  percent=0
  status="Downloading 0%"
  task=scope.launch {
   var staged:Int?=null
   try{
    withContext(Dispatchers.IO){
     val apk=File.createTempFile("mygs-update-",".apk",activity.cacheDir)
     try{
      val progress={done:Int->activity.runOnUiThread{if(working&&sessionId==null){percent=done;status="Downloading $done%"}}}
      apk.outputStream().buffered().use{out->when(candidate){
       is HostOffer->downloadApk(candidate.apk,out,{offset->
        ensureActive()
        val reply=model.feature(candidate.host.id,"GET",candidate.apk.chunk(offset))
        check(reply?.status==200&&reply.contentType==APK_TYPE){"APK chunk unavailable"}
        reply.body
       },progress)
       is OnlineOffer->checkNotNull(online).download(candidate.file,out,{ensureActive()},progress)
      }}
      ensureActive()
      val info=manager.getPackageArchiveInfo(apk.path,signingFlags())
      val archive=info?.appVersion()
      check(when(candidate){
       is HostOffer->candidate.apk.acceptsArchive(installedVersion(),archive)
       is OnlineOffer->candidate.file.acceptsArchive(installedVersion(),archive,info?.versionName)
      }){"APK package, version or signer mismatch"}
      staged=stage(apk)
     }finally{apk.delete()}
    }
    if(!free()||!available(candidate)){
     status="Update paused"
     return@launch
    }
    val id=checkNotNull(staged)
    val callback=PendingIntent.getBroadcast(activity,id,Intent(resultAction).setPackage(packageName),
     PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE)
    installer.openSession(id).use{it.commit(callback.intentSender)}
    sessionId=id
    staged=null
    status="Confirm installation"
   }catch(cancelled:CancellationException){
    status="Update paused"
    throw cancelled
   }catch(error:Exception){
    Log.w(TAG,"Android update failed",error)
    status="Update failed"
   }finally{
    staged?.let(::abandon)
    task=null
    if(sessionId==null)clearWork()
   }
  }
 }

 private fun stage(apk:File):Int {
  val params=PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply{
   setAppPackageName(packageName)
   setSize(apk.length())
   if(Build.VERSION.SDK_INT>=31)setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_REQUIRED)
  }
  val id=installer.createSession(params)
  try{
   installer.openSession(id).use{session->
    session.openWrite("base.apk",0,apk.length()).use{out->
     apk.inputStream().use{it.copyTo(out)}
     session.fsync(out)
    }
   }
   return id
  }catch(error:Exception){
   abandon(id)
   throw error
  }
 }

 private var asking:Job?=null
 private fun prompt(){
  val intent=confirmation?:return
  if(!mayPrompt()){
   // Typing ends without a call here; the app coming back asks again itself.
   if(asking?.isActive!=true)asking=scope.launch{while(foreground&&confirmation!=null){delay(TYPING_MS);if(mayPrompt())prompt()}}
   return
  }
  confirmation=null
  try{
   activity.startActivity(intent)
  }catch(error:Exception){
   Log.w(TAG,"Could not open package installer",error)
   finishInstall("Installer unavailable")
  }
 }
 private fun finishInstall(message:String){
  sessionId?.let(::abandon)
  sessionId=null
  confirmation=null
  clearWork()
  status=message
 }
 private fun clearWork(){
  working=false
  activeOffer=null
 }
 private fun abandon(id:Int){runCatching{installer.abandonSession(id)}}
 override fun close(){
  closed=true
  model.updateContact=null
  task?.cancel()
  sessionId?.let(::abandon)
  activity.unregisterReceiver(receiver)
 }

 @Suppress("DEPRECATION")
 private fun confirmationIntent(intent:Intent):Intent? =
  if(Build.VERSION.SDK_INT>=33)intent.getParcelableExtra(Intent.EXTRA_INTENT,Intent::class.java)
  else intent.getParcelableExtra(Intent.EXTRA_INTENT)

 @Suppress("DEPRECATION")
 private fun signingFlags()=if(Build.VERSION.SDK_INT>=28)PackageManager.GET_SIGNING_CERTIFICATES else PackageManager.GET_SIGNATURES
 @Suppress("DEPRECATION")
 private fun installedVersion()=checkNotNull(manager.getPackageInfo(packageName,signingFlags()).appVersion())
 @Suppress("DEPRECATION")
 private fun PackageInfo.appVersion():AppVersion? {
  val signatures=if(Build.VERSION.SDK_INT>=28)signingInfo?.apkContentsSigners else signatures
  val bytes=signatures?.singleOrNull()?.toByteArray()?:return null
  val version=if(Build.VERSION.SDK_INT>=28)longVersionCode else versionCode.toLong()
  return AppVersion(packageName,version,MessageDigest.getInstance("SHA-256").digest(bytes).hex())
 }

 private companion object {
  const val TAG="MygsClientUpdates"
  const val SETTLE_MS=2*1000L
  const val START_MS=8*1000L
  const val WATCH_MS=10*60*1000L
  const val TYPING_MS=1000L
 }
}
