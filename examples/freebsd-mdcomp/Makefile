CC ?= cc
CFLAGS ?= -std=c99 -O2 -Wall -Wextra -Werror
INC := ../../crates/ramtier-ffi/include
LIB := ../../target/release/libramtier_ffi.a

all: mdcomp_demo

mdcomp_demo: mdcomp_demo.c $(LIB)
	$(CC) $(CFLAGS) -I$(INC) mdcomp_demo.c $(LIB) -lpthread -ldl -lm -o mdcomp_demo

test: mdcomp_demo
	./mdcomp_demo

clean:
	rm -f mdcomp_demo
