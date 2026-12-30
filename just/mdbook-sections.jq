# mdBook shows headings only on the active page. A chapter with child pages
# must put all its sections in SUMMARY.md so they remain visible together.
def has_section:
  reduce (split("\n")[]) as $line ({};
    if .fence then
      .fence as $end
      | if $line | test($end) then .fence = null else . end
    elif $line | test("^ {0,3}(```|~~~)") then
      ($line | capture("^ {0,3}(?<mark>`{3,}|~{3,})").mark) as $mark
      | .fence = "^ {0,3}\($mark)+[ \t]*$"
    elif $line | test("^ {0,3}#{2,6}[ \t]+") then .found = true
    else . end
  ) | .found;

.[1]
| [.items[] | recurse(.Chapter?.sub_items[]?) | .Chapter?
   | select(.sub_items | length > 0) | select(.content | has_section) | .path] as $mixed
| if $mixed == [] then .
  else error("\($mixed | join(", ")): move sections into child pages in SUMMARY.md; headings disappear on sibling pages")
  end
