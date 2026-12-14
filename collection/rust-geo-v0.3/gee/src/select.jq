def safe: type=="string" and length>0 and (test("[[:cntrl:]]")|not);
# Single-band assets: accept raster:bands (STAC 1.0), bands (1.1), or
# direct asset-level declarations. Reject conflicts rather than guessing.
def declarations:
  [., (if has("raster:bands") then ."raster:bands" else [] end |
       if type=="array" and length<=1 then .[] else error("expected one raster:bands entry") end),
      (if has("bands") then .bands else [] end |
       if type=="array" and length<=1 then .[] else error("expected one bands entry") end)] |
  if all(.[];type=="object") then . else error("invalid band metadata") end;
def unit:
  declarations as $decl |
  if any($decl[]; (has("scale") and .scale!=1) or (has("offset") and .offset!=0)
                or (has("raster:scale") and ."raster:scale"!=1)
                or (has("raster:offset") and ."raster:offset"!=0))
  then error("nonidentity or invalid STAC scale/offset: pre-scale before paired compositing")
  else ([$decl[]|to_entries[]|select(.key=="unit" or .key=="raster:unit")|.value]|unique) as $u |
    if ($u|length)>1 or any($u[]; (safe|not) or (test("^\\s|\\s$"))) then error("invalid or conflicting STAC units")
    else ($u[0] // "") end
  end;
def stac_nodata:
  ([declarations[]|to_entries[]|select(.key=="nodata" or .key=="raster:nodata")|.value|select(.!=null)]|unique) as $n |
  if ($n|length)==0 then ""
  elif ($n|length)>1 then error("conflicting STAC nodata")
  elif ($n[0]|type=="number" and isfinite) then ($n[0]|tostring)
  elif ($n[0]=="nan" or $n[0]=="inf" or $n[0]=="-inf") then $n[0]
  else error("unsupported STAC nodata") end;
def day:
  if type=="string" and test("^[0-9]{4}-[0-9]{2}-[0-9]{2}$") and
    ((.+"T00:00:00Z"|fromdateiso8601|todateiso8601|.[0:10])==.)
  then . else error("invalid date") end;
def box:
  if type=="array" and length==4 and all(.[];type=="number" and isfinite) and
     .[0]>=-180 and .[2]<=180 and .[1]>=-90 and .[3]<=90 and
     .[0]<.[2] and .[1]<.[3]
  then . else error("expected west,south,east,north, nonwrapping WGS84") end;
if length==1 then .[0] else error("expected exactly one catalog") end |
($bbox|split(",")|map(tonumber)|box) as $b |
if ($start|day)>=($end|day) then error("invalid date range") else . end |
if .type!="FeatureCollection" or (.features|type)!="array" then error("expected STAC ItemCollection") else . end |
.features[] |
if .type!="Feature" or (.stac_version|safe|not) or (.id|safe|not) or
   (.properties.datetime|safe|not) or
   (.properties.datetime|test("^[0-9]{4}-[0-9]{2}-[0-9]{2}T([01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9]([.][0-9]+)?Z$")|not)
then error("expected STAC feature with id and UTC datetime (Z)") else . end |
(.properties.datetime[0:10]|day) as $d |
(.bbox|box) as $a |
select($d>=$start and $d<$end and $a[0]<$b[2] and $a[2]>$b[0] and $a[1]<$b[3] and $a[3]>$b[1]) |
([.id,.properties.datetime,.assets[$band].href,.assets[$qa].href] +
 (if $pair=="" then [] else [.assets[$pair].href] end)) as $hrefs |
if all($hrefs[];safe) then
  if $pair=="" then $hrefs
  else $hrefs + [(.assets[$band]|unit),(.assets[$pair]|unit),(.assets[$qa]|unit),(.assets[$band]|stac_nodata),(.assets[$pair]|stac_nodata),(.assets[$qa]|stac_nodata)] end | join("\t")
else error("missing asset or unsafe id/href") end
