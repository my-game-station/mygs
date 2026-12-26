package app.mygs.receiver.tv

import android.app.admin.DeviceAdminReceiver
import android.app.admin.DevicePolicyManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent

/** MyGS Launcher as a device admin with only the force-lock policy: the screensaver's Turn off after. */
class StandbyAdmin:DeviceAdminReceiver()

object Standby {
 private fun component(context:Context)=ComponentName(context,StandbyAdmin::class.java)
 private fun dpm(context:Context)=context.getSystemService(DevicePolicyManager::class.java)
 fun active(context:Context)=runCatching{dpm(context).isAdminActive(component(context))}.getOrDefault(false)
 /** Android's own screen that asks to make MyGS Launcher an admin. */
 fun ask(context:Context)=Intent(DevicePolicyManager.ACTION_ADD_DEVICE_ADMIN)
  .putExtra(DevicePolicyManager.EXTRA_DEVICE_ADMIN,component(context))
  .putExtra(DevicePolicyManager.EXTRA_ADD_EXPLANATION,"Lets the screensaver turn the TV off after the time you choose.")
 /** Off: no longer an admin, so the app can be uninstalled again. */
 fun remove(context:Context){runCatching{dpm(context).removeActiveAdmin(component(context))}}
 /** Android's question to become an admin is open: the choice it is for is saved only with its answer. */
 var asking=false
 /** Gives the right back when nothing uses it: granted without its choice kept, or left from an older build. */
 fun giveBackUnused(context:Context,turnOffAfter:String){if(standbyUnused(active(context),turnOffAfter,asking))remove(context)}
 /** The TV goes to standby, as with its power button. */
 fun lock(context:Context){runCatching{dpm(context).lockNow()}}
}

internal fun standbyUnused(admin:Boolean,turnOffAfter:String,asking:Boolean)=admin&&turnOffAfter=="off"&&!asking

/** The countdown line shows this long before the TV turns off. */
const val COUNTDOWN_MS=10_000L
/**
 * The seconds left on the countdown [elapsed] ms into the screensaver with Turn off after at [afterMs] (0 is Off):
 * null before the last [COUNTDOWN_MS], 0 once it is time to turn off.
 */
fun turnOffIn(elapsed:Long,afterMs:Long):Int?{
 if(afterMs<=0)return null
 val left=afterMs-elapsed
 if(left>COUNTDOWN_MS)return null
 return ((left.coerceAtLeast(0)+999)/1000).toInt()
}
