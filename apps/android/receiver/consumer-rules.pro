# JNI resolves these exact class and method names in the independent MIT library.
-keep class app.mygs.receiver.Native { *; }
-keepclasseswithmembernames,includedescriptorclasses class * { native <methods>; }
# Thrown from JNI by name when the host removed this device.
-keep class app.mygs.receiver.RevokedException { <init>(java.lang.String); }
