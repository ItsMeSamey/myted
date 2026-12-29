#!/bin/bash
# No app execution or user state access. Reject fixture code in the product.
set -euo pipefail
if (( $# != 1 && $# != 2 )); then
    echo "Usage: $0 product-myted [uninstalled-myted-qa]" >&2
    exit 2
fi
product=$1
test -x "$product"
# All MYTED_* literals are test-only; production code has no environment
# switch beginning with this prefix. The fixture-only FFI must also be absent.
if grep -aFq 'MYTED_' "$product" || grep -aFq 'history_graph_qa_imported' "$product"; then
    echo 'MyTed production executable contains QA fixture hooks' >&2
    exit 1
fi
if (( $# == 2 )); then
    qa=$2
    test -x "$qa"
    test ! "$qa" -ef "$product"
    grep -aFq 'MYTED_SMOKE' "$qa"
    grep -aFq 'MYTED_GRAPH_TOPOLOGY_PERF' "$qa"
fi
printf 'MyTed production fixture separation passed\n'
