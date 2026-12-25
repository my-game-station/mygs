package app.mygs.receiver
import org.json.JSONArray
import org.json.JSONObject
import java.security.MessageDigest

/** Mirrors `ControllerType` in input/myinput/src/arrival.rs. */
enum class ControllerType(val wire: String) { DUALSENSE("dualsense"), DUALSENSE_EDGE("dualsense_edge"), DUALSHOCK4("dualshock4"), XBOX("xbox"), SWITCH_PRO("switch_pro"), STEAM("steam"), GENERIC("generic") }
data class Capabilities(val motion: Boolean, val touchpad: Boolean, val rumble: Boolean, val triggerRumble: Boolean = false, val lights: Boolean = false, val battery: Boolean = false, val paddles: Int = 0)

fun stableIdentity(installId: String, purpose: String): String =
 MessageDigest.getInstance("SHA-256").digest("$installId:$purpose".toByteArray()).joinToString("") { "%02x".format(it) }

/**
 * One slot (0 unless [slot] says otherwise). Snapshots go out in `controllers[]` only after the host's reply seated the current generation.
 * One thread drives it (send an arrival, then wait for its reply before the next); the fields are volatile because
 * the session's neutral packet reads them from another thread.
 */
class ControllerLane(private val identity: String, slot: Int = 0, private val nextGeneration: ((Int) -> Long)? = null) {
 @Volatile var slot = slot
  private set
 @Volatile var generation = 0L
  private set
 /** The host seated the current generation: [controllers] carries the state. */
 @Volatile var live = false
  private set
 @Volatile var emulator: String? = null
  private set
 init { require(identity.matches(Regex("[0-9a-f]{64}"))) { "identity must be 64 lowercase hex digits" }; require(slot in 0 until MAX_SLOTS) }

 @Synchronized fun moveTo(slot: Int) {
  require(slot in 0 until MAX_SLOTS)
  leave(); this.slot = slot
 }
 @Synchronized fun arrive(type: ControllerType, caps: Capabilities, generation: Long = nextGeneration?.invoke(slot) ?: this.generation + 1): JSONObject {
  this.generation = generation; live = false; emulator = null
  val c = JSONObject().put("motion", caps.motion).put("touchpad", caps.touchpad).put("rumble", caps.rumble).put("trigger_rumble", caps.triggerRumble).put("lights", caps.lights).put("battery", caps.battery).put("paddles", caps.paddles)
  val a = JSONObject().put("slot", slot).put("generation", generation).put("type", type.wire).put("identity", identity).put("capabilities", c).put("raw", JSONObject.NULL)
  return JSONObject().put("type", "controllers").put("arrivals", JSONArray().put(a))
 }

 /** `emulators` is `[[slot, kind], ...]`; no entry for [slot] means the host did not seat it. */
 fun accepted(reply: JSONObject) {
  val list = reply.optJSONArray("emulators")
  emulator = (0 until (list?.length() ?: 0)).map { list!!.getJSONArray(it) }.firstOrNull { it.getInt(0) == slot }?.getString(1)
  live = emulator != null && generation > 0
 }

 @Synchronized fun controllers(state: JSONObject): JSONArray =
  if (live) JSONArray().put(JSONObject().put("slot", slot).put("generation", generation).put("state", state)) else JSONArray()

 fun leave() { live = false; emulator = null }
}

/** `MAX_CONTROLLER_SLOTS` in input/myinput: a host that lists `input-v2` takes this many. */
const val MAX_SLOTS = 16
/** `LEGACY_CONTROLLER_SLOTS`: what an older host takes. */
const val LEGACY_SLOTS = 4

/**
 * Each attached pad gets the lowest free slot from [firstSlot]. The phone can give slot 0 to touch.
 * A pad keeps its slot by its descriptor while it is away, so a reconnect plays as
 * the same player; only when every slot is taken does a new pad take an absent one's. Main thread, except [states],
 * which any thread reads.
 */
class PadSlots(firstSlot: Int, private val phone: Boolean = false, private val identityOf: (String) -> String) {
 var firstSlot = firstSlot
  private set
 private val byKey = LinkedHashMap<Pair<String, Int>, ControllerLane>()
 /** Device id to lane, for the pads attached now. */
 @Volatile private var present = mapOf<Int, ControllerLane>()
 /** Slots whose arrival went out since the pad came: one each, until it leaves. */
 private val asked = HashSet<Int>()
 private val generations = LongArray(MAX_SLOTS)
 fun nextGeneration(slot: Int) = ++generations[slot]
 fun holds(slot: Int) = present.values.any { it.slot == slot }
 /** Touch in With controller follows the highest slot currently held by a pad. */
 fun afterPads(): Int? = ((present.values.maxOfOrNull { it.slot } ?: -1) + 1).takeIf { it < max }

 private var shifted: ControllerLane? = null
 /** When touch takes slot 0, move its pad if there is space. Put it back when touch yields. */
 fun setFirstSlot(first: Int): Int? {
  if (first == firstSlot) return null
  firstSlot = first
  val zero = byKey.values.firstOrNull { it.slot == 0 }
  val lane = if (first == 1) zero.also { shifted = it }
   else zero ?: shifted?.takeIf { it in byKey.values } ?: byKey.values.firstOrNull { it.slot == 1 }
  if (first == 0) shifted = null
  if (lane == null || lane.slot == 0 && first == 0) return null
  val old = lane.slot
  val to = if (first == 0) 0 else freeSlot(present.values.map { it.slot }.toSet())
  val id = present.entries.firstOrNull { it.value == lane }?.key
  lane.leave(); asked.remove(old)
  if (to != null) lane.moveTo(to) else if (id != null) present = present - id
  return old.takeIf { id != null }
 }

 private fun freeSlot(used: Set<Int>): Int? =
  (firstSlot until max).firstOrNull { s -> byKey.values.none { it.slot == s } }
   ?: byKey.entries.firstOrNull { it.value.slot !in used && it.value.slot in firstSlot until max }
    ?.let { byKey.remove(it.key)!!.slot }
 /** Slots the host takes: [MAX_SLOTS] once it lists `input-v2`, [LEGACY_SLOTS] before. */
 @Volatile var max = LEGACY_SLOTS

 /** The lane of device [id] (descriptor [key]), taking a slot for a new pad; null when every slot is in use. */
 fun assign(id: Int, key: String): ControllerLane? {
  present[id]?.let { return it }
  val used = present.values.map { it.slot }.toSet()
  val kept = byKey.entries.firstOrNull { (k, lane) -> k.first == key && lane.slot !in used && lane.slot in firstSlot until max }?.value
  val lane = kept ?: run {
   val free = if (phone && firstSlot == 0 && present.isEmpty()) {
    // A different first pad can still take player one after touch has played alone.
    byKey.entries.firstOrNull { it.value.slot == 0 }?.let { byKey.remove(it.key) }
    0
   } else freeSlot(used) ?: return null
   val blocked = byKey.entries.firstOrNull { (k, lane) -> k.first == key && lane.slot < firstSlot }?.value
   blocked?.also { it.moveTo(free) } ?: run {
    val copy = (0 until max).first { (key to it) !in byKey }
    val identity = if (copy == 0) key else "$key:copy:$copy"
    ControllerLane(identityOf(identity), free, ::nextGeneration).also { byKey[key to copy] = it }
   }
  }
  present = present + (id to lane)
  return lane
 }
 /** True once per visit: the pad's arrival should go out now. */
 fun ask(lane: ControllerLane) = asked.add(lane.slot)
 /** An arrival that never reached the send queue: it is asked for again. */
 fun unask(lane: ControllerLane) { asked.remove(lane.slot) }
 /** The host's reply to the arrival of [slot]. */
 fun accepted(slot: Int, generation: Long, reply: JSONObject) {
  present.values.firstOrNull { it.slot == slot && it.generation == generation }
   ?.let { if (reply.optBoolean("ok")) it.accepted(reply) else it.leave() }
 }
 /** A feedback report belongs to the seated generation of this slot. */
 fun acceptsFeedback(slot: Int, generation: Long) =
  present.values.any { it.slot == slot && it.live && it.generation == generation }
 /** Device [id] went away (or plays another way): its slot is kept for its return. */
 fun gone(id: Int): Int? { val lane = present[id] ?: return null; lane.leave(); asked.remove(lane.slot); present = present - id; return lane.slot }
 /** A new stream attach: every pad arrives again. */
 fun reattached() { present.values.forEach { it.leave() }; asked.clear() }
 /** The slot holding the device [id], once the host seats it. */
 fun playingSlot(id: Int): Int? = present[id]?.takeIf { it.live }?.slot
 /** The device ids whose slot the host seated, in the order they took one. */
 fun playing(): List<Int> = present.filterValues { it.live }.keys.toList()
 /** One `controllers[]` entry per seated pad, with [stateOf] its device's state. */
 fun states(stateOf: (Int) -> JSONObject): JSONArray {
  val out = JSONArray()
  for ((id, lane) in present) if (lane.live) lane.controllers(stateOf(id)).let { if (it.length() > 0) out.put(it.get(0)) }
  return out
 }
 fun clear() { present.values.forEach { it.leave() }; present = emptyMap(); asked.clear() }
}
