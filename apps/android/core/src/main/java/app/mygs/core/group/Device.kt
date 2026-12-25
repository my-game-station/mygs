package app.mygs.core.group

/** The port a host listens on unless the owner changed it; this device listens there too while in the foreground. */
const val DEFAULT_PORT=48200

/** What this device tells the host it is: a tablet from a 600 dp smallest width. */
fun deviceKind(smallestWidthDp:Int)=if(smallestWidthDp>=600)"tablet" else "phone"

/** This device's name in the group: trimmed, no control characters, at most 40 characters (the group's limit). */
fun cleanDeviceName(name:String):String =
 name.trim().filter{!it.isISOControl()}.take(40).trim().ifEmpty{"Phone"}

/** A typed address as `address:port`: an IP literal, with the default port when none is given. */
fun manualEndpoint(text:String):String? {
 val value=text.trim()
 val (address,port)=when {
  value.startsWith("[") -> {
   val close=value.indexOf(']');if(close<0)return null
   val rest=value.substring(close+1)
   value.substring(1,close) to if(rest.isEmpty())DEFAULT_PORT.toString() else if(rest.startsWith(":"))rest.substring(1) else return null
  }
  value.count{it==':'}==1 -> value.substringBefore(':') to value.substringAfter(':')
  else -> value to DEFAULT_PORT.toString()
 }
 val number=port.toIntOrNull()?:return null
 if(!isAddressLiteral(address)||number !in 1..65535)return null
 return endpoint(address,number)
}

/** An IPv4 or IPv6 literal. Never a name: nothing here may cause a DNS lookup. */
internal fun isAddressLiteral(text:String):Boolean {
 if(text.isEmpty()||text.length>45)return false
 val v4=text.split('.')
 if(v4.size==4&&v4.all{part->part.isNotEmpty()&&part.length<=3&&part.all{it.isDigit()}&&part.toInt()<=255})return true
 if(!text.contains(':')||text.count{it==':'}>7)return false
 return text.all{it.isDigit()||it in 'a'..'f'||it in 'A'..'F'||it==':'||it=='.'}&&
  (text.count{it=='.'}==0||isAddressLiteral(text.substringAfterLast(':')))
}

/** `address:port`, with IPv6 in brackets. */
internal fun endpoint(address:String,port:Int)=if(address.contains(':'))"[$address]:$port" else "$address:$port"

/** The address of `address:port`, without IPv6 brackets. */
fun endpointAddress(endpoint:String)=endpoint.substringBeforeLast(':').removePrefix("[").removeSuffix("]")
