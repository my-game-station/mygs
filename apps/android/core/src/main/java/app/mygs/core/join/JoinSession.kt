package app.mygs.core.join

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.mygs.core.virtual.ControllerChoice
import app.mygs.core.virtual.ControllerChoice.Active
import app.mygs.core.virtual.VirtualController
import app.mygs.receiver.Capabilities
import app.mygs.core.virtual.OnScreen
import app.mygs.receiver.ControllerLane
import app.mygs.receiver.ControllerType
import app.mygs.receiver.Native
import app.mygs.receiver.PadBit
import app.mygs.receiver.neutralState
import org.json.JSONArray
import org.json.JSONObject

/** One attach connection (receiver `Native.attach*`, apps/android/native/src/attach.rs), so [JoinSession] runs on the JVM. */
interface AttachNative {
 /** `{"type":"arrive","arrivals":[..]}` or `{"type":"depart","departures":[[slot,generation]]}`; the native side sends them in order. */
 fun command(json: String)
 /** An input state holding only `controllers[]`. */
 fun input(json: String)
 /** One event: joined, reply, feedback, error, then ended or failed. */
 fun poll(): String?
 /** Leaves (released pads, Disconnect, close) and frees the handle. */
 fun close()
}

/** Opens the connection at once; throws IllegalArgumentException for a bad host record. */
class NativeAttach(endpoint: String, certificate: ByteArray, instance: String) : AttachNative {
 private val handle = Native.attachOpen(endpoint, certificate, instance)
 override fun command(json: String) = Native.attachCommand(handle, json)
 override fun input(json: String) = Native.attachInput(handle, json)
 override fun poll() = Native.attachPoll(handle)
 override fun close() = Native.attachClose(handle)
}

sealed interface JoinState {
 data object Connecting : JoinState
 /** [note]: why the host did not seat the controller; null while it plays (or waits for the reply). */
 data class Joined(val note: String? = null) : JoinState
 /** [message]: null after Leave or the host ending the join (a quiet end), else the reason in plain words. */
 data class Ended(val message: String?) : JoinState
}

/**
 * One phone joined to a running game as one controller in slot 0, with no video. Main thread only. The controller is
 * a physical pad or a virtual one without keys and mouse ([VirtualController.forJoin]); input carries only `controllers[]`.
 * A swap departs the old generation, then arrives the new one with the lane's same stable identity, so the host gives
 * the same player back. [poll] reads the native events; [feedback] gets the seated controller's feedback.
 */
class JoinSession(private val native: AttachNative, val lane: ControllerLane, private val feedback: (JSONObject) -> Unit = {}) {
 var state by mutableStateOf<JoinState>(JoinState.Connecting); private set
 var pick by mutableStateOf<Active?>(null); private set
 /** The virtual controller that plays, already without keys and mouse; null for a physical pad. */
 var virtual by mutableStateOf<VirtualController?>(null); private set
 private var caps: Capabilities? = null
 private var connected = false
 private var hidden = false
 private val closed get() = state is JoinState.Ended
 /** The generation last asked for; 0 before the first arrival. */
 private var generation = 0L
 /** Arrivals sent and not answered: only the newest one's reply seats the lane. */
 private var waiting = 0
 /** The physical pads on the phone, by device id, in the order they connected. */
 private val pads = LinkedHashMap<Int, Pair<ControllerType, Capabilities>>()
 /**
  * The Auto rule, as in a stream: a pad connecting takes over, the playing one going away brings the virtual one back.
  * A virtual controller picked while pads are connected stays (On) until a pick by hand.
  */
 private var choice: ControllerChoice? = null

 /** A physical pad on the phone; while joined on Auto it takes over. */
 fun padAdded(id: Int, type: ControllerType, caps: Capabilities) { pads[id] = type to caps; choice?.physicalConnected(id, type, caps); follow() }
 fun padGone(id: Int) { pads.remove(id); choice?.physicalGone(id); follow() }

 /** The controller that joins, by hand; it arrives once the connection holds its role. [fallback]: the virtual one Auto falls back to. */
 fun join(pick: Active, fallback: VirtualController) {
  if (closed || pick == Active.None) return
  val virtual = (pick as? Active.Virtual)?.vc ?: fallback
  val c = ControllerChoice(if (pick is Active.Virtual && pads.isNotEmpty()) OnScreen.ON else OnScreen.AUTO, virtual)
  // The picked pad first: Auto plays the first pad connected.
  (pick as? Active.Physical)?.let { p -> c.physicalConnected(p.deviceId, p.type, pads[p.deviceId]?.second ?: PAD) }
  pads.forEach { (id, p) -> c.physicalConnected(id, p.first, p.second) }
  c.drain(); choice = c
  play(c.active)
 }

 /** Another controller mid-game, by hand: the old one is released and departs, then the new one arrives as the same player. */
 fun swap(pick: Active, fallback: VirtualController) = join(pick, fallback)

 private fun follow() { val c = choice ?: return; if (c.drain().isNotEmpty()) play(c.active) }

 private fun play(next: Active) {
  if (next == Active.None) return
  val vc = (next as? Active.Virtual)?.vc?.forJoin()
  val nextCaps = vc?.let(ControllerChoice::capabilities) ?: pads[(next as? Active.Physical)?.deviceId]?.second ?: PAD
  val old = pick
  // Another layout the host sees as the same controller plays at once: nothing departs or arrives again.
  val same = old is Active.Virtual && next is Active.Virtual && old.vc.kind.type == next.vc.kind.type && caps == nextCaps
  pick = next; virtual = vc; caps = nextCaps
  if (same || !connected) return
  if (generation > 0) {
   neutral()
   native.command(JSONObject().put("type", "depart").put("departures", JSONArray().put(JSONArray().put(0).put(generation))).toString())
   lane.leave()
  }
  arrive()
 }

 private fun arrive() {
  val type = when (val p = pick) { is Active.Physical -> p.type; is Active.Virtual -> p.vc.kind.type; else -> null } ?: return
  val arrival = lane.arrive(type, caps!!)
  generation = arrival.getJSONArray("arrivals").getJSONObject(0).getLong("generation")
  waiting++
  native.command(arrival.put("type", "arrive").toString())
 }

 /** The newest input state ([app.mygs.receiver.InputCapture.snapshot] with [lane]): only its `controllers[]` goes out, without Guide (as on the desktop). */
 fun input(snapshot: JSONObject) {
  if (!connected || hidden || closed) return
  val controllers = snapshot.optJSONArray("controllers") ?: JSONArray()
  for (i in 0 until controllers.length()) controllers.optJSONObject(i)?.optJSONObject("state")?.let { it.put("buttons", it.optInt("buttons") and (1 shl PadBit.GUIDE).inv()) }
  native.input(JSONObject().put("controllers", controllers).toString())
 }

 /** Home, the lock screen or another app: nothing held stays pressed, then input stops until [foreground]. The join stays. */
 fun background() { neutral(); hidden = true }
 fun foreground() { hidden = false }

 private fun neutral() {
  if (connected && !closed) native.input(JSONObject().put("controllers", neutralState(lane).getJSONArray("controllers")).toString())
 }

 /** The owner leaves: released pads, then the native leave. */
 fun leave() {
  if (closed) return
  neutral(); end(null)
 }

 private fun end(message: String?) { lane.leave(); state = JoinState.Ended(message); native.close() }

 /** Handles every waiting native event. */
 fun poll() {
  while (!closed) {
   val e = native.poll()?.let { runCatching { JSONObject(it) }.getOrNull() } ?: return
   when (e.optString("event")) {
    "joined" -> { connected = true; state = JoinState.Joined(); arrive() }
    "reply" -> if (e.optString("command") == "arrive" && --waiting <= 0) {
     waiting = 0
     if (e.optBoolean("ok")) lane.accepted(JSONObject().put("emulators", e.optJSONArray("admitted") ?: JSONArray())) else lane.leave()
     state = JoinState.Joined(if (lane.emulator != null) null else seatWords(e))
    }
    "feedback" -> if (e.optLong("controller_generation", generation) == generation && lane.emulator != null) feedback(e)
    "ended" -> end(null)
    "failed" -> end(joinWords(e.optString("code")))
   }
  }
 }

 private companion object { val PAD = Capabilities(motion = false, touchpad = false, rumble = true) }

 private fun seatWords(reply: JSONObject): String = when (reply.optJSONArray("refused")?.optJSONArray(0)?.optString(1)) {
  "unsupported" -> "The game cannot use this controller"
  "full" -> "Four players already play"
  else -> "The host did not accept the controller"
 }
}
