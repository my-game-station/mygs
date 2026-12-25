package app.mygs.core.hosts

import org.json.JSONArray
import org.json.JSONObject
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.NetworkInterface

data class WakeInterface(val mac:String,val enabled:Boolean?)

const val WAKING="Waking..."

fun magicPacket(mac:String):ByteArray? {
 val parts=mac.split(':')
 if(parts.size!=6||parts.any{it.length!=2||it.any{c->c !in '0'..'9'&&c !in 'a'..'f'&&c !in 'A'..'F'}})return null
 val address=parts.map{it.toInt(16).toByte()}.toByteArray()
 if(address.all{it==0.toByte()}||address[0].toInt() and 1!=0)return null
 return ByteArray(102){i->if(i<6)0xff.toByte() else address[(i-6)%6]}
}

internal fun wakeInterfaces(data:JSONArray?):List<WakeInterface>? = data?.let{list->
 (0 until minOf(list.length(),32)).mapNotNull{i->
  val item=list.optJSONObject(i)?:return@mapNotNull null
  val mac=item.optString("mac").lowercase()
  if(magicPacket(mac)==null)return@mapNotNull null
  WakeInterface(mac,item.opt("enabled") as? Boolean)
 }
}

internal fun List<WakeInterface>.toJson()=JSONArray(map{item->JSONObject().put("mac",item.mac).put("enabled",item.enabled)})

/** The host's last known IPv4 address and its subnet broadcast, taken as a /24 (the prefix is
 * not stored): they reach a host across subnets, mesh Wi-Fi and VPN subnet routers. */
internal fun storedWakeTargets(address:String):List<InetAddress> {
 val parts=address.substringBeforeLast(':').split('.')
 val octets=parts.mapNotNull{it.toIntOrNull()?.takeIf{n->n in 0..255&&it==n.toString()}}
 if(parts.size!=4||octets.size!=4||octets[0]==0||octets[0]==127||octets[0]>=224)return emptyList()
 val ip=InetAddress.getByAddress(octets.map{it.toByte()}.toByteArray())
 val broadcast=InetAddress.getByAddress(byteArrayOf(octets[0].toByte(),octets[1].toByte(),octets[2].toByte(),255.toByte()))
 return listOf(ip,broadcast).distinct()
}

internal fun sendWake(interfaces:List<WakeInterface>,address:String=""){
 val packets=interfaces.mapNotNull{magicPacket(it.mac)}.distinctBy{it.toList()}
 val broadcasts=linkedSetOf(InetAddress.getByName("255.255.255.255"))
 runCatching{
  NetworkInterface.getNetworkInterfaces()?.toList().orEmpty().filter{it.isUp&&!it.isLoopback&&!it.isVirtual}.forEach{network->
   network.interfaceAddresses.mapNotNullTo(broadcasts){it.broadcast}
  }
 }
 broadcasts.addAll(storedWakeTargets(address))
 DatagramSocket().use{socket->
  socket.broadcast=true
  repeat(3){round->
   if(round!=0)Thread.sleep(1000)
   for(packet in packets)for(address in broadcasts)for(port in listOf(9,7)){
    runCatching{socket.send(DatagramPacket(packet,packet.size,address,port))}
   }
  }
 }
}
