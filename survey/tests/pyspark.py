from pyspark.sql import SparkSession
s=SparkSession.builder.master("local[1]").config("spark.ui.enabled","false").getOrCreate(); assert s.range(10).selectExpr("sum(id) s").collect()[0].s==45; s.stop()
print("OK")
