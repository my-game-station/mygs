package app.mygs.receiver

import org.json.JSONObject

/** A bounded feature reply. Binary bodies are never converted to text or base64. */
class FeatureResponse private constructor(
 val status:Int,
 val contentType:String,
 val etag:String?,
 body:ByteArray
) {
 private val bytes=body.copyOf()
 val body:ByteArray get()=bytes.copyOf()
 companion object {
  /** Public for the tests of the modules that read replies. */
  fun decode(frame:ByteArray,expectedRequestId:Long):FeatureResponse {
   var newline=-1
   for(i in 0 until minOf(frame.size,65537)){if(frame[i]==10.toByte()){newline=i;break}}
   require(newline in 1..65536){"Invalid feature header framing"}
   val header=try{JSONObject(String(frame,0,newline,Charsets.UTF_8))}catch(e:Exception){throw IllegalArgumentException("Invalid feature header",e)}
   require(header.getLong("request_id")==expectedRequestId){"Feature request ID mismatch"}
   val status=header.getInt("status");val length=header.getLong("length")
   val contentType=header.getString("content_type");val etag=if(header.isNull("etag"))null else header.getString("etag")
   require(status in 100..599&&length in 0..33554432&&length==frame.size-newline-1L){"Invalid feature status or length"}
   require(status!=304||length==0L){"304 must have an empty body"}
   require(contentType.isNotEmpty()&&contentType.length<=1024&&contentType.none{it.isISOControl()}){"Invalid content type"}
   require(etag==null||(etag.length<=1024&&etag.none{it.isISOControl()})){"Invalid ETag"}
   return FeatureResponse(status,contentType,etag,frame.copyOfRange(newline+1,frame.size))
  }
 }
}
