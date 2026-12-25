package app.mygs.receiver.tv

import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.mygs.receiver.ReceiverTelemetry
import org.json.JSONObject
import java.util.Locale
import app.mygs.core.stream.*
import app.mygs.ui.*

/*
 * The performance bar: one slim line over the game, live figures only, each a coloured label and
 * its value (the idea of GameHub's stats bar on Android; nothing is taken from it). A figure with
 * no value is left out, as in the one-line bar of the MyGS Phone app (the GPL Moonlight Android fork).
 */


/** Reads the player's figures itself, so the once-a-second change redraws the bar alone. */
@Composable
fun PerfBar(player:TvPlayer,modifier:Modifier=Modifier)=
 StatsRow(perfItems(player.facts,player.perf,player.hostStats),Tv.Hint,Tv.Caption,Tv.ControlRadius,PaddingValues(horizontal=10.dp,vertical=4.dp),12.dp,4.dp,
  modifier.padding(horizontal=Tv.SafeX,vertical=Tv.SafeY))
