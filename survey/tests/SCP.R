suppressPackageStartupMessages(library(SCP)); set.seed(1)
data(pancreas_sub); s <- Seurat::UpdateSeuratObject(pancreas_sub); s <- Standard_SCP(s,linear_reduction_dims=20); stopifnot(length(Seurat::Reductions(s))>1); p <- CellDimPlot(s,group.by="SubCellType",reduction="StandardUMAP2D"); ggplot2::ggsave("a.png",p); stopifnot(file.size("a.png")>1000)
cat("OK\n")
