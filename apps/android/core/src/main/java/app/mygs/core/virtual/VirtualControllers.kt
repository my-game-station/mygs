package app.mygs.core.virtual

import android.content.Context
import android.content.SharedPreferences
import app.mygs.core.virtual.Control.*
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

/**
 * The owner's virtual controllers on this phone, in private preferences ("virtual_controllers"):
 * key `all` holds `{"version":1,"controllers":[...]}`, key `defaults` the game key to controller id map.
 * [defaults] come first and are never stored. Nothing unread is lost: an entry that does not fully decode
 * (unknown kind, unknown or invalid control) is written back untouched and cannot be saved over, and a
 * document that is corrupt or of another version is never written.
 */
class VirtualControllers(private val prefs: SharedPreferences) {
 constructor(context: Context) : this(context.getSharedPreferences("virtual_controllers", Context.MODE_PRIVATE))

 /** One stored entry as read: [raw] is written back unless replaced; [vc] is null when unreadable; [complete] when it decoded whole. */
 private class Entry(val raw: Any, val vc: VirtualController?, val complete: Boolean)
 /** [writable] is false for a corrupt document or one of another version. */
 private class Doc(val entries: List<Entry>, val writable: Boolean)

 fun all(): List<VirtualController> = defaults() + read().entries.mapNotNull { it.vc }

 /** Saves or replaces [vc]. False for a default ([duplicate] it first), an entry this app cannot fully read, or an unwritable file. */
 fun save(vc: VirtualController): Boolean {
  val doc = read()
  if (isDefault(vc.id) || !doc.writable) return false
  val at = doc.entries.indexOfFirst { it.vc?.id == vc.id }
  if (at >= 0 && !doc.entries[at].complete) return false
  val entry = Entry(encode(vc), vc, true)
  write(if (at >= 0) doc.entries.toMutableList().also { it[at] = entry } else doc.entries + entry); return true
 }

 fun delete(id: String): Boolean {
  val doc = read()
  if (isDefault(id) || !doc.writable || doc.entries.none { it.vc?.id == id }) return false
  write(doc.entries.filterNot { it.vc?.id == id }); return true
 }

 /** A saved copy of [id] under a new id, or null when [id] is unknown or nothing can be saved. */
 fun duplicate(id: String): VirtualController? {
  val source = all().firstOrNull { it.id == id } ?: return null
  val copy = source.copy(id = UUID.randomUUID().toString(), name = "${source.name} copy")
  return copy.takeIf { save(it) }
 }

 /** The game's default virtual controller on this phone, while it still exists. */
 fun defaultFor(gameKey: String): String? {
  val id = gameDefaults()?.optString(gameKey, "")?.ifEmpty { null } ?: return null
  return id.takeIf { all().any { it.id == id } }
 }

 /** Sets or, with null, clears the game's default. False when the stored map is corrupt (it is kept). */
 fun setDefault(gameKey: String, id: String?): Boolean {
  val map = gameDefaults() ?: return false
  if (id == null) map.remove(gameKey) else map.put(gameKey, id)
  prefs.edit().putString("defaults", map.toString()).apply(); return true
 }

 /** Every saved game choice: game key to controller id, read once (ids may name deleted controllers). */
 fun gameChoices(): Map<String, String> = gameDefaults()?.let { m -> m.keys().asSequence().associateWith { m.optString(it, "") }.filterValues { it.isNotEmpty() } } ?: emptyMap()

 private fun isDefault(id: String) = defaults().any { it.id == id }
 private fun gameDefaults() = runCatching { JSONObject(prefs.getString("defaults", null) ?: "{}") }.getOrNull()

 private fun read(): Doc {
  val text = prefs.getString("all", null) ?: return Doc(emptyList(), true)
  val doc = runCatching { JSONObject(text) }.getOrNull() ?: return Doc(emptyList(), false)
  val list = doc.optJSONArray("controllers") ?: return Doc(emptyList(), false)
  val entries = (0 until list.length()).map { i ->
   val raw = list.get(i)
   val decoded = (raw as? JSONObject)?.let { runCatching { decode(it) }.getOrNull() }
   val vc = decoded?.first?.takeUnless { isDefault(it.id) }
   Entry(raw, vc, vc != null && decoded?.second == true)
  }
  return Doc(entries, doc.optInt("version", -1) == 1)
 }

 private fun write(entries: List<Entry>) {
  val doc = JSONObject().put("version", 1).put("controllers", JSONArray(entries.map { it.raw }))
  prefs.edit().putString("all", doc.toString()).apply()
 }
}

private fun encode(vc: VirtualController): JSONObject = JSONObject()
 .put("id", vc.id).put("name", vc.name).put("kind", vc.kind.name)
 .put("gyro", JSONObject().put("mode", vc.gyro.mode.name).put("sensitivity", vc.gyro.sensitivity.toDouble())
  .put("active", vc.gyro.active.name).put("hold", vc.gyro.holdControl ?: JSONObject.NULL))
 .put("controls", JSONArray(vc.controls.map(::encode)))

private fun encode(c: Control): JSONObject {
 val o = JSONObject().put("id", c.id).put("x", c.x.toDouble()).put("y", c.y.toDouble()).put("size", c.size.toDouble())
  .put("opacity", c.opacity.toDouble()).put("tick", c.tick)
 when (c) {
  is Button -> o.put("type", "button").put("send", c.send.name).also { if (c.autoFire) it.put("auto_fire", true) }
  is Stick -> o.put("type", "stick").put("side", c.side.name).put("floating", c.floating)
  is DPad -> o.put("type", "dpad")
  is Trigger -> o.put("type", "trigger").put("side", c.side.name)
  is Touchpad -> o.put("type", "touchpad")
  is Key -> o.put("type", "key").put("evdev", c.evdev).put("label", c.label)
  is StickKeys -> o.put("type", "stick_keys").put("up", c.up).put("left", c.left).put("down", c.down).put("right", c.right)
  is MouseArea -> o.put("type", "mouse_area").put("gain", c.gain.toDouble()).put("width", c.width.toDouble()).put("height", c.height.toDouble())
  is Click -> o.put("type", "click").put("button", c.button)
  is Scroll -> o.put("type", "scroll")
  is Gyro -> o.put("type", "gyro")
  is Accelerometer -> o.put("type", "accelerometer")
  is Vibration -> o.put("type", "vibration")
 }
 return o
}

/** The largest layout file [importLayout] reads, and the most controls one may hold. */
const val LAYOUT_FILE_MAX_BYTES = 256 * 1024
const val LAYOUT_MAX_CONTROLS = 64

/** [vc] as a file to share: `{"mygs_layout":1,"controller":{...}}`, the stored form of one controller. */
fun exportLayout(vc: VirtualController): String = JSONObject().put("mygs_layout", 1).put("controller", encode(vc)).toString(1)

/**
 * A shared layout file as a controller under a new id, or null when the file is too large, not a version 1 layout,
 * holds too many controls or any control this app cannot read whole (nothing is half imported).
 */
fun importLayout(bytes: ByteArray): VirtualController? {
 if (bytes.size > LAYOUT_FILE_MAX_BYTES) return null
 return runCatching {
  val doc = JSONObject(String(bytes, Charsets.UTF_8))
  require(doc.getInt("mygs_layout") == 1)
  val o = doc.getJSONObject("controller")
  require(o.getJSONArray("controls").length() <= LAYOUT_MAX_CONTROLS)
  val (vc, complete) = decode(o)
  require(complete && vc.name.isNotBlank() && vc.controls.map { it.id }.toSet().size == vc.controls.size)
  vc.copy(id = UUID.randomUUID().toString(), name = vc.name.take(64))
 }.getOrNull()
}

/** The controller and whether every control decoded. */
private fun decode(o: JSONObject): Pair<VirtualController, Boolean> {
 val g = o.getJSONObject("gyro")
 val gyro = GyroSetting(GyroMode.valueOf(g.getString("mode")), g.getDouble("sensitivity").toFloat(), Activation.valueOf(g.getString("active")),
  if (g.isNull("hold")) null else g.getString("hold"))
 require(gyro.sensitivity.isFinite() && gyro.sensitivity > 0f)
 val list = o.getJSONArray("controls")
 // An unknown or invalid control (from a newer app) is left out of the layout; the stored entry keeps it.
 val controls = (0 until list.length()).mapNotNull { i -> runCatching { decodeControl(list.getJSONObject(i)) }.getOrNull() }
 return VirtualController(o.getString("id"), o.getString("name"), Kind.valueOf(o.getString("kind")), controls, gyro) to (controls.size == list.length())
}

private val NO_TICK = setOf("touchpad", "mouse_area", "scroll", "gyro", "accelerometer", "vibration")

private fun decodeControl(o: JSONObject): Control {
 val id = o.getString("id"); val x = o.getDouble("x").toFloat(); val y = o.getDouble("y").toFloat()
 val s = o.getDouble("size").toFloat(); val a = o.getDouble("opacity").toFloat(); val type = o.getString("type")
 // Stored without "tick": the control's own default.
 val t = if (o.has("tick")) o.getBoolean("tick") else type !in NO_TICK
 require(x.isFinite() && y.isFinite() && s.isFinite() && s > 0f && a in 0f..1f)
 return when (type) {
  "button" -> Button(id, x, y, s, a, t, Send.valueOf(o.getString("send")), o.optBoolean("auto_fire", false))
  "stick" -> Stick(id, x, y, s, a, t, Side.valueOf(o.getString("side")), o.getBoolean("floating"))
  "dpad" -> DPad(id, x, y, s, a, t)
  "trigger" -> Trigger(id, x, y, s, a, t, Side.valueOf(o.getString("side")))
  "touchpad" -> Touchpad(id, x, y, s, a, t)
  "key" -> Key(id, x, y, s, a, t, o.getInt("evdev"), o.getString("label"))
  "stick_keys" -> StickKeys(id, x, y, s, a, t, o.getInt("up"), o.getInt("left"), o.getInt("down"), o.getInt("right"))
  "mouse_area" -> MouseArea(id, x, y, s, a, t, o.getDouble("gain").toFloat(), o.getDouble("width").toFloat(), o.getDouble("height").toFloat())
   .also { require(it.gain.isFinite() && it.gain > 0f && it.width > 0f && it.width <= 1f && it.height > 0f && it.height <= 1f) }
  "click" -> Click(id, x, y, s, a, t, o.getInt("button")).also { require(it.button in 0..2) }
  "scroll" -> Scroll(id, x, y, s, a, t)
  "gyro" -> Gyro(id, x, y, s, a, t)
  "accelerometer" -> Accelerometer(id, x, y, s, a, t)
  "vibration" -> Vibration(id, x, y, s, a, t)
  else -> error("unknown control $type")
 }
}
