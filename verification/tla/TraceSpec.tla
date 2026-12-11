---- MODULE TraceSpec ----
(***************************************************************************)
(* Trace validation. TraceSpec is Coordinator with Logged = TRUE, limited  *)
(* to behaviors whose Log steps write the recorded lines in order. Steps   *)
(* without a line (shared lock, blob and record writes, slot drop, rustc   *)
(* exit, SIGKILL) stay free.                                               *)
(*                                                                         *)
(* TLC checks the invariant NotAccepted. A violation is a behavior that    *)
(* writes the whole log, so the model explains the log. "No error" means   *)
(* that no behavior of the model writes this log.                          *)
(***************************************************************************)
\* TraceData (written by trace.sh for each log) defines:
\*   TraceProcs, TraceKeys  the processes and keys of the log
\*   TraceWant              the key of each process
\*   TraceSlots, TraceFaults
\*   Trace                  sequence of <<process, event>>
EXTENDS Coordinator, TraceData

VARIABLE ti

TInit == Init /\ want = TraceWant /\ ti = 0

Silent(p) == Step(p) \/ RustcEnd(p) \/ Kill(p)

TNext ==
  \/ \E p \in Procs : Silent(p) /\ ti' = ti
  \/ /\ ti < Len(Trace)
     /\ LET line == Trace[ti + 1] IN
          /\ pend[line[1]] = line[2]
          /\ Log(line[1])
     /\ ti' = ti + 1

TraceBehavior == TInit /\ [][TNext]_<<vars, ti>>

NotAccepted == ti < Len(Trace)
====
