def entries_for($kind):
  if type!="array" or length==0 then error("missing receipt list") else .[] end |
  if (.path|type=="string" and length>0 and (test("[[:cntrl:]]")|not)) and
     (.sha256|type=="string" and test("^[a-f0-9]{64}$"))
  then [$kind,.sha256,.path]|join("\t") else error("bad path or SHA-256") end;
if length!=1 then error("expected exactly one receipt") else .[0] end |
if .receipts.version!=1 or (.receipts.outputs|length)!=(if has("paired_band") then 2 else 1 end)
then error("unsupported or incomplete receipt") else .receipts end |
(.inputs|entries_for("I")), (.outputs|entries_for("O"))
