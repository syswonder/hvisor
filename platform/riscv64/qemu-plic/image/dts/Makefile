DTS_FILES := $(filter-out zone1-asterinas.dts,$(wildcard *.dts))
DTB_FILES := $(DTS_FILES:.dts=.dtb)

all: $(DTB_FILES)
%.dtb: %.dts
	dtc -I dts -O dtb $< -o $@
clean:
	rm -f $(DTB_FILES)