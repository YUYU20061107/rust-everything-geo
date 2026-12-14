(split("\n")|map(select(length>0)|split("\t"))) as $rows |
{
 software:$version, source:$input,
 receipts:{version:1,inputs_relative_to:"invocation directory",outputs_relative_to:"manifest directory",
   inputs:[$rows[]|select(.[0]=="I")|{path:.[2],sha256:.[1]}],
   outputs:[$rows[]|select(.[0]=="O")|{path:.[2],sha256:.[1]}]},
 query:{start_inclusive:$start,end_exclusive:$end,bbox:($bbox|split(",")|map(tonumber)),crop:false},
 band:$band,qa:$qa,valid_scl:[4,5,6],algorithm:"median of valid raw values; midpoint for even samples",
 grid:{shape:$shape,geotransform:$gt,crs_wkt:$wkt},dtype:"Float32",nodata:-9999,valid_pixels:$valid,valid_samples:$n,
 items:[$rows[]|select(.[0]=="S")|.[1:]|
   {id:.[0],datetime:.[1],data_href:.[2],qa_href:.[3]} +
   (if $pair!="" then {paired_href:.[4]} else {} end)]
}
| if $pair=="" then . else
    .items |= (to_entries|map(.value + {scene_index:(.key+1)}))
    | . + {
      paired_band:$pair, bands:[$band,$pair], dtype:"Float64",
      algorithm:"nearest observed spectrum to coordinatewise median of jointly valid observations",
      spectral_unit:(if $unit=="" then null else $unit end),
      distance:"Euclidean, unscaled raw values",tie_break:(if $tie=="id" then "smallest UTF-8 item ID" else "first in filtered input order" end),
      provenance:{href:$prov,dtype:"UInt32",bands:["scene_index","shared_count"],nodata:0,
                  scene_index:"1-based items array index; 0 means no jointly valid sample"}
    }
  end
