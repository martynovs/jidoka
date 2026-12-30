# Keep links into the source tree working in the published book, too.
def chapter:
  .content |= gsub("\\]\\((?<dir>(?:[^\\s()/]+/)+)?README\\.md(?=[#)])"; "](\(.dir // "./")");

.[1] | walk(if type == "object" and has("Chapter") then .Chapter |= chapter else . end)
