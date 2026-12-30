Store <- setRefClass("Store", methods = list(folder = function() R_user_dir("firstuse", "cache")))
setGeneric("fill", function(store) standardGeneric("fill"))
setMethod("fill", "Store", function(store) download.file("https://packages.test/data", store$folder()))
