package app.mygs.ui

import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.LinkOption
import java.nio.file.StandardCopyOption
import java.util.zip.GZIPInputStream
import java.util.zip.GZIPOutputStream

/** Only the small colour field is cached. Gzip detects corrupt or incomplete pixel data. */
internal fun readGradient(file:File,version:Int,w:Int,h:Int):IntArray?=try{
 if(!Files.isRegularFile(file.toPath(),LinkOption.NOFOLLOW_LINKS))null
 else file.inputStream().buffered().use{raw->
  DataInputStream(GZIPInputStream(raw).buffered()).use{input->
   if(input.readInt()!=version||input.readInt()!=w||input.readInt()!=h)null
   else IntArray(w*h){input.readInt()}.takeIf{input.read()==-1}
  }
 }
}catch(_:IOException){null}

internal fun writeGradient(file:File,version:Int,w:Int,h:Int,pixels:IntArray){
 val temp=File.createTempFile("gradient-",".tmp",file.parentFile)
 try{
  temp.outputStream().buffered().use{raw->
   DataOutputStream(GZIPOutputStream(raw).buffered()).use{out->
    out.writeInt(version);out.writeInt(w);out.writeInt(h)
    pixels.forEach{out.writeInt(it)}
   }
  }
  Files.move(temp.toPath(),file.toPath(),StandardCopyOption.ATOMIC_MOVE,StandardCopyOption.REPLACE_EXISTING)
 }finally{temp.delete()}
}
