import os
import tempfile
import duckdb


def tpch_dir():
    return os.environ.get("TPCH_DATA_DIR") or os.path.join(tempfile.gettempdir(), "tpch_sf1")


def ensure_tpch_data(out_dir=None):
    out_dir = out_dir or tpch_dir()
    li_path = os.path.join(out_dir, "lineitem.parquet")
    ord_path = os.path.join(out_dir, "orders.parquet")
    nulls_path = os.path.join(out_dir, "lineitem_nulls.parquet")
    if all(os.path.isfile(p) for p in (li_path, ord_path, nulls_path)):
        return out_dir

    os.makedirs(out_dir, exist_ok=True)
    print(f"Generating normalized TPC-H SF=1 Parquet files in {out_dir}...", flush=True)
    con = duckdb.connect(":memory:")
    try:
        con.execute("LOAD tpch;")
    except Exception:
        con.execute("INSTALL tpch; LOAD tpch;")
    con.execute("CALL dbgen(sf=1);")

    li_sql = li_path.replace("\\", "/")
    ord_sql = ord_path.replace("\\", "/")
    nulls_sql = nulls_path.replace("\\", "/")

    con.execute(f"""
        COPY (
            SELECT
                CAST(l_orderkey AS BIGINT) AS l_orderkey,
                CAST(l_partkey AS BIGINT) AS l_partkey,
                CAST(l_suppkey AS BIGINT) AS l_suppkey,
                CAST(l_linenumber AS INTEGER) AS l_linenumber,
                CAST(l_quantity AS DOUBLE) AS l_quantity,
                CAST(l_extendedprice AS DOUBLE) AS l_extendedprice,
                CAST(l_discount AS DOUBLE) AS l_discount,
                CAST(l_tax AS DOUBLE) AS l_tax,
                CAST(l_returnflag AS VARCHAR) AS l_returnflag,
                CAST(l_linestatus AS VARCHAR) AS l_linestatus,
                CAST(l_shipdate AS DATE) AS l_shipdate,
                CAST(l_commitdate AS DATE) AS l_commitdate,
                CAST(l_receiptdate AS DATE) AS l_receiptdate,
                CAST(l_shipinstruct AS VARCHAR) AS l_shipinstruct,
                CAST(l_shipmode AS VARCHAR) AS l_shipmode,
                CAST(l_comment AS VARCHAR) AS l_comment
            FROM lineitem
        ) TO '{li_sql}' (FORMAT PARQUET, COMPRESSION SNAPPY);
    """)

    con.execute(f"""
        COPY (
            SELECT
                CAST(o_orderkey AS BIGINT) AS o_orderkey,
                CAST(o_custkey AS BIGINT) AS o_custkey,
                CAST(o_orderstatus AS VARCHAR) AS o_orderstatus,
                CAST(o_totalprice AS DOUBLE) AS o_totalprice,
                CAST(o_orderdate AS DATE) AS o_orderdate,
                CAST(o_orderpriority AS VARCHAR) AS o_orderpriority,
                CAST(o_clerk AS VARCHAR) AS o_clerk,
                CAST(o_shippriority AS INTEGER) AS o_shippriority,
                CAST(o_comment AS VARCHAR) AS o_comment
            FROM orders
        ) TO '{ord_sql}' (FORMAT PARQUET, COMPRESSION SNAPPY);
    """)

    con.execute(f"""
        COPY (
            SELECT
                CAST(l_orderkey AS BIGINT) AS l_orderkey,
                CAST(l_partkey AS BIGINT) AS l_partkey,
                CAST(l_suppkey AS BIGINT) AS l_suppkey,
                CAST(l_linenumber AS INTEGER) AS l_linenumber,
                CASE WHEN (hash(l_orderkey, l_linenumber, 1) % 20) = 0 THEN NULL ELSE CAST(l_quantity AS DOUBLE) END AS l_quantity,
                CASE WHEN (hash(l_orderkey, l_linenumber, 2) % 20) = 0 THEN NULL ELSE CAST(l_extendedprice AS DOUBLE) END AS l_extendedprice,
                CASE WHEN (hash(l_orderkey, l_linenumber, 3) % 20) = 0 THEN NULL ELSE CAST(l_discount AS DOUBLE) END AS l_discount,
                CASE WHEN (hash(l_orderkey, l_linenumber, 4) % 20) = 0 THEN NULL ELSE CAST(l_tax AS DOUBLE) END AS l_tax,
                CAST(l_returnflag AS VARCHAR) AS l_returnflag,
                CAST(l_linestatus AS VARCHAR) AS l_linestatus,
                CASE WHEN (hash(l_orderkey, l_linenumber, 5) % 20) = 0 THEN NULL ELSE CAST(l_shipdate AS DATE) END AS l_shipdate,
                CAST(l_commitdate AS DATE) AS l_commitdate,
                CAST(l_receiptdate AS DATE) AS l_receiptdate,
                CAST(l_shipinstruct AS VARCHAR) AS l_shipinstruct,
                CAST(l_shipmode AS VARCHAR) AS l_shipmode,
                CAST(l_comment AS VARCHAR) AS l_comment
            FROM lineitem
        ) TO '{nulls_sql}' (FORMAT PARQUET, COMPRESSION SNAPPY);
    """)

    print("TPC-H SF=1 Parquet generation complete.", flush=True)
    return out_dir


if __name__ == "__main__":
    ensure_tpch_data()
