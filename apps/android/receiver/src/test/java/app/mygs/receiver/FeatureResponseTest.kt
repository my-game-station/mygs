package app.mygs.receiver

import org.junit.Assert.*
import org.junit.Test

class FeatureResponseTest {
 private fun frame(status:Int=200,length:Int=4,body:ByteArray=byteArrayOf(0,-1,10,0)) =
  "{\"request_id\":7,\"status\":$status,\"content_type\":\"image/png\",\"length\":$length,\"etag\":\"fixture\"}\n".toByteArray()+body
 @Test fun preservesBinaryStatusAndMetadata() {
  val reply=FeatureResponse.decode(frame(),7)
  assertEquals(200,reply.status);assertEquals("image/png",reply.contentType);assertEquals("fixture",reply.etag)
  assertArrayEquals(byteArrayOf(0,-1,10,0),reply.body)
  val data=reply.body;data[0]=42;assertEquals(0,reply.body[0].toInt())
 }
 @Test fun rejectsTruncatedExtraOversizeMismatchAndInvalid304() {
  for(data in listOf(frame(length=5),frame(length=3),frame(length=33554433),frame(status=304),ByteArray(65538){65})) {
   assertThrows(IllegalArgumentException::class.java){FeatureResponse.decode(data,7)}
  }
  assertThrows(IllegalArgumentException::class.java){FeatureResponse.decode(frame(),8)}
  assertEquals(0,FeatureResponse.decode(frame(status=304,length=0,body=byteArrayOf()),7).body.size)
 }
}
