package app.mygs.receiver.tv

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.text.format.DateFormat
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.lifecycle.compose.LifecycleStartEffect
import java.util.Date
import java.util.Locale

private val CLOCK_TURNS=listOf(Intent.ACTION_TIME_TICK,Intent.ACTION_TIME_CHANGED,Intent.ACTION_TIMEZONE_CHANGED)

/** The launcher's clock: the time in the TV's 12 or 24 hour format and, under it, a short date ("Fri 4 Dec"), lifted off the wallpaper by [BAR_SHADOW]. */
@Composable
fun Clock(showDate:Boolean,modifier:Modifier=Modifier){
 val context=LocalContext.current
 var now by remember{mutableLongStateOf(System.currentTimeMillis())}
 // Android tells each minute's turn, and a clock or time zone set meanwhile; read again when the TV wakes to Home, which
 // hears nothing while it sleeps. Nothing else recomposes.
 LifecycleStartEffect(context){
  now=System.currentTimeMillis()
  val turn=object:BroadcastReceiver(){override fun onReceive(c:Context,i:Intent){now=System.currentTimeMillis()}}
  context.registerReceiver(turn,IntentFilter().apply{CLOCK_TURNS.forEach(::addAction)})
  onStopOrDispose{context.unregisterReceiver(turn)}
 }
 val date=Date(now)
 Column(modifier,horizontalAlignment=Alignment.End){
  // Never cut short: the clock takes the room it needs (a squeezed one showed only "…").
  StartupText(DateFormat.getTimeFormat(context).format(date),Tv.ItemTitle.copy(fontFamily=null,fontWeight=FontWeight.Medium),BAR_SHADOW,softWrap=false)
  if(showDate)StartupText(java.text.SimpleDateFormat(DateFormat.getBestDateTimePattern(Locale.getDefault(),"EEEdMMM"),Locale.getDefault()).format(date),Tv.Hint.copy(color=BarInk),BAR_SHADOW,softWrap=false,
   // The date hangs under the time and takes no height, so the time sits on the bar's line with the tabs and tools.
   modifier=Modifier.layout{m,c->val p=m.measure(c);layout(p.width,0){p.place(0,0)}})
 }
}
