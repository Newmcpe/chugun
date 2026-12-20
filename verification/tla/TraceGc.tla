---- MODULE TraceGc ----
(***************************************************************************)
(* Trace validation. The log of a collector run holds the records that it  *)
(* read and the leases and roots that it scanned. TraceGc starts in that   *)
(* state and lets only the collector steps run. Each step must write the   *)
(* next recorded line, and the guards of StoreGc must allow each delete.   *)
(* The exclusion of publishers and sessions is not part of this check; the *)
(* mutants of StoreGc.tla cover it.                                        *)
(*                                                                         *)
(* TLC checks the invariant NotAccepted. A violation is a behavior that    *)
(* writes the whole log. "No error" means that the guards reject the log.  *)
(***************************************************************************)
\* TraceData (written by trace-gc.sh for each log) defines TraceRecs, TraceBlobs,
\* TraceSess, TraceBlobsOf, TraceEvents, and the state at the start:
\* TraceRecsInit, TraceBlobsInit, TraceRootsInit, TraceLease, TraceExecInit,
\* TraceXl.
EXTENDS StoreGc, TraceData

TInit ==
  /\ blobs = TraceBlobsInit /\ recs = TraceRecsInit /\ roots = TraceRootsInit
  /\ lease = TraceLease /\ held = [s \in Sess |-> None]
  /\ pst = [p \in Pubs |-> "idle"] /\ pw = [p \in Pubs |-> None]
  /\ gc = "idle" /\ runs = 0
  /\ ex = TraceExecInit /\ xl = TraceXl /\ snapX = {}
  /\ deletedExecLeased = FALSE /\ deletedExecRooted = FALSE
  /\ snap1 = {} /\ snapR = {}
  /\ deletedLeased = FALSE /\ deletedRooted = FALSE
  /\ ti = 0

TNext ==
  \/ GcLock \/ GcRead \/ GcScan1 \/ GcSweep \/ GcUnlock
  \/ \E r \in Recs : GcDelRec(r) \/ GcEvict(r)
  \/ \E b \in Blobs : GcDelBlob(b) \/ GcDelExec(b)

TSpec == TInit /\ [][TNext]_vars

NotAccepted == ~(ti = Len(Trace) /\ gc = "idle")

====
