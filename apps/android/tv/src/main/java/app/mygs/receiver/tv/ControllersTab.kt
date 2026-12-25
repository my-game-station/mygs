package app.mygs.receiver.tv

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import app.mygs.core.pads.HostPad
import app.mygs.core.pads.parseHostPads
import app.mygs.core.library.HostStatus
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import app.mygs.ui.localPadFamily

/** This TV's controllers and each online host's, read every 3 s while the app is in front (the activity closes the clients when it stops). */
@Composable
fun rememberPads(app:TvApp):Pair<List<PadRef.Local>,Map<String,List<HostPad>>>{
 var local by remember{mutableStateOf(app.localPads())}
 var remote by remember{mutableStateOf<Map<String,List<HostPad>>>(emptyMap())}
 val online=app.model.views.filter{it.status==HostStatus.ONLINE}
 val lifecycle=LocalLifecycleOwner.current.lifecycle
 LaunchedEffect(online.map{it.host.id}){
  lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED){while(true){
   local=app.localPads()
   remote=withContext(Dispatchers.IO){online.associate{v->v.host.id to (app.model.feature(v.host.id,"GET","/mygs/v1/controllers")?.takeIf{it.status==200}?.let{runCatching{parseHostPads(String(it.body))}.getOrNull()}?:emptyList())}}
   delay(3000)
  }}
 }
 return local to remote
}

/** MyGS Launcher's Controllers tab: this TV's controllers, then each host's, each opening its live test. */
@Composable
fun ControllersTab(app:TvApp){
 val (local,remote)=rememberPads(app)
 val hosts=app.model.views.filter{remote[it.host.id].orEmpty().isNotEmpty()}
 // Nothing anywhere: one centred line, not a caption in a corner of an empty screen.
 if(local.isEmpty()&&hosts.isEmpty())return Column(Modifier.fillMaxSize(),verticalArrangement=Arrangement.Center,horizontalAlignment=Alignment.CenterHorizontally){
  GlyphIcon(Glyph.PAD,48.dp,Tv.Muted)
  Spacer(Modifier.height(14.dp))
  Txt("No controllers connected",Tv.ItemTitle)
 }
 Column(Modifier.fillMaxSize().padding(top=TAB_TOP)){
  LazyVerticalGrid(GridCells.Fixed(4),Modifier.weight(1f),contentPadding=tabGridPadding(),horizontalArrangement=Arrangement.spacedBy(18.dp),verticalArrangement=Arrangement.spacedBy(18.dp)){
   item(key="tv",span={GridItemSpan(maxLineSpan)}){SectionTitle(friendlyDeviceName(app.group.status?.me?.name))}
   if(local.isEmpty())item(key="none",span={GridItemSpan(maxLineSpan)}){Txt("No controllers connected",Tv.Row.copy(color=Tv.Muted))}
   items(local,key={"l${it.deviceId}"}){p->
    Tile(Glyph.PAD,p.name,"Test",Modifier.remembered("controllers","l${p.deviceId}",first=p==local.first()),pad=remember(p.deviceId){localPadFamily(p.deviceId)}){app.nav.go(Route.PadTest(p))}
   }
   hosts.forEach{v->
    item(key="h${v.host.id}",span={GridItemSpan(maxLineSpan)}){SectionTitle(v.host.name)}
    items(remote[v.host.id].orEmpty(),key={"r${v.host.id}${it.id}"}){p->
     Tile(Glyph.PAD,p.name,p.line,Modifier.remembered("controllers","r${v.host.id}${p.id}"),pad=p.family){app.nav.go(Route.PadTest(PadRef.Remote(v.host.id,p.id,p.name,v.host.name,p.family)))}
    }
   }
  }
 }
}
